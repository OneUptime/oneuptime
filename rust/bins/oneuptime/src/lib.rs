//! Unified multi-role `oneuptime` server & migration CLI binary.

mod beside;
mod boot_warnings;
mod datastores;
#[cfg(target_os = "linux")]
mod memory;
mod migrate;
mod migrations_at_start;
mod ops;

use axum::extract::ConnectInfo;
use axum::Router;
use clap::{Parser, Subcommand};
use hyper::body::Incoming;
use hyper_util::rt::{TokioExecutor, TokioIo, TokioTimer};
use hyper_util::server::conn::auto::Builder as ConnectionBuilder;
use hyper_util::service::TowerToHyperService;
use ou_app::datastore_wait::{Datastore, DatastoreWait};
use ou_app::EnterpriseModule;
use ou_cache::CacheMode;
use ou_config::{AppConfig, AppRole, ConfigError, EnvSource, FeatureSet};
use ou_db_ch::ReleaseTables;
use ou_notifications::email_logos;
use ou_runtime::faults::{self, essential, FAULT_EXIT_DEADLINE};
use ou_runtime::listen::{address, listen};
use ou_runtime::printing::{self, print_last};
use ou_runtime::requests::AtWork;
use ou_runtime::{
    init_tracing, GateState, GracefulShutdownBudget, LogOutput, LogStream, RuntimeState,
    ShutdownController, ShutdownSignal, StartupGate,
};
use std::ffi::{OsStr, OsString};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::runtime::Runtime;
use tokio::sync::{watch, Mutex};
use tower::ServiceExt as _;

/// Maximum time the HTTP server waits for lingering connections (such as a
/// client that opened a TCP socket and sent only half a request) to finish
/// after a shutdown signal arrives before cutting them (`#13914`, matching
/// Runner's `METRICS_SERVER_DRAIN_MS` and Node's `HttpServerDrain`).
pub const HTTP_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

/// The longest the last send of OneUptime's own metrics may hold up a stop.
const OWN_TELEMETRY_FLUSH_TIMEOUT: Duration = Duration::from_secs(10);

/// The Enterprise Edition's module, as an Enterprise build of the server
/// hands it to [`run`] (`ee/Rust`), or `None` for the Community build
/// (`src/main.rs`).
pub type Enterprise = Option<Arc<dyn EnterpriseModule>>;

/// CLI arguments for the unified `oneuptime` binary.
#[derive(Debug, Parser)]
#[command(
    name = "oneuptime",
    version,
    about = "OneUptime unified Rust backend, probe, and migration binary"
)]
pub struct Cli {
    /// Process role override (`all|api|ingest|telemetry-writer|worker|critical-worker|status-page|probe|home`).
    #[arg(long)]
    pub role: Option<String>,
    /// Listen port override.
    #[arg(long)]
    pub port: Option<u16>,
    /// Optional `config.env` file path loaded before environment variables.
    #[arg(long)]
    pub env_file: Option<PathBuf>,
    /// Validate configuration, print active role & feature sets as JSON, and exit.
    #[arg(long)]
    pub check_config: bool,
    /// Optional subcommand (e.g. `migrate`).
    #[command(subcommand)]
    pub command: Option<Command>,
}

/// Supported subcommands of the `oneuptime` binary.
#[derive(Debug, Subcommand)]
pub enum Command {
    /// Migrate PostgreSQL and ClickHouse and set the installation up, as `packages/App/Migrate.ts` does.
    Migrate {
        /// Plan migrations without modifying databases.
        #[arg(long)]
        dry_run: bool,
        /// Permit upgrading across a major version boundary.
        #[arg(long)]
        allow_major_skip: bool,
        /// Only check that this release can use the datastores the settings lead to.
        #[arg(long)]
        check_connection: bool,
    },
    /// Let a master admin back in who lost their second step or their password and has no other
    /// master admin to ask: removes their second steps, ends their sessions and prints a link to
    /// choose a password. Run it where the server runs, with the server's settings.
    RecoverAdmin {
        /// The email address they sign in with.
        email: String,
    },
    /// Look up the addresses of a name, or the name that each DNS server of this machine has for
    /// an address, as the probe does. Its image has no nslookup.
    Lookup {
        /// A name, such as server.example.com, or an address, such as 10.0.0.5.
        name_or_address: String,
    },
    /// Generate (or `--check`) the OpenAPI spec, Terraform & Crossplane providers, MCP tool
    /// schemas and TypeScript SDK from ou-schema-ir (`ou_codegen::generate`).
    Generate(ou_codegen::GenerateArgs),
    /// `oneuptime doctor`, `backup` and `restore`: what a self-hoster runs on a Docker Compose install.
    #[command(flatten)]
    Ops(ou_ops::OpsCommand),
}

/// Resolves the bind address for the native OTLP/gRPC listener (`:4317`)
/// when `FeatureSet::Telemetry` is enabled (`#14435`).
///
/// Honors `RECEIVES_INGRESS_TRAFFIC=false` (disabling the listener, matching
/// Node's `TelemetryListeners`) and reads `OTLP_GRPC_PORT`. When unset or blank,
/// defaults to [`ou_telemetry::otlp_grpc::DEFAULT_OTLP_GRPC_PORT`] (`4317`) on
/// `config.bind_host`, matching Node's `GrpcServer.ts` so OTLP/gRPC exporters
/// work out of the box with Compose and Helm. Setting `OTLP_GRPC_PORT` to
/// `"off"` or `"false"` disables the listener. Deliberately ignores
/// `ONEUPTIME_OTLP_GRPC_PORT`, which Compose uses for the ingress host binding.
pub fn otlp_grpc_bind_addr(
    config: &AppConfig,
    env: &EnvSource,
) -> Result<Option<SocketAddr>, String> {
    if !config.enabled_features.contains(&FeatureSet::Telemetry) {
        return Ok(None);
    }
    if !env.is_switch_on("RECEIVES_INGRESS_TRAFFIC") {
        tracing::info!(
            "RECEIVES_INGRESS_TRAFFIC=false: skipping OTLP gRPC listener because this process receives no external ingress traffic"
        );
        return Ok(None);
    }
    let ip = config.bind_host.parse::<IpAddr>().map_err(|e| {
        format!(
            "invalid BIND_HOST '{}' for OTLP gRPC listener: {e}",
            config.bind_host
        )
    })?;
    let Some(raw) = env.get_non_empty("OTLP_GRPC_PORT") else {
        return Ok(Some(SocketAddr::new(
            ip,
            ou_telemetry::otlp_grpc::DEFAULT_OTLP_GRPC_PORT,
        )));
    };
    if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("false") {
        return Ok(None);
    }
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Ok(Some(addr));
    }
    if let Ok(port) = raw.parse::<u16>() {
        return Ok(Some(SocketAddr::new(ip, port)));
    }
    Err(format!("invalid OTLP gRPC port '{raw}'"))
}

/// Resolves the standalone MQTT v3.1.1 TCP broker configuration (`:1883`)
/// when `FeatureSet::Telemetry` is enabled (`#14435`).
///
/// Honors `RECEIVES_INGRESS_TRAFFIC=false`, reads `MQTT_INGEST_ENABLED`,
/// `MQTT_INGEST_PORT`, and `MQTT_MAX_CONNECTIONS` via
/// [`ou_app::ingest::MqttTcpConfig::from_env`], and binds to `config.bind_host`.
pub fn mqtt_tcp_config(
    config: &AppConfig,
    env: &EnvSource,
) -> Option<ou_app::ingest::MqttTcpConfig> {
    if !config.enabled_features.contains(&FeatureSet::Telemetry) {
        return None;
    }
    if !env.is_switch_on("RECEIVES_INGRESS_TRAFFIC") {
        tracing::info!(
            "RECEIVES_INGRESS_TRAFFIC=false: skipping MQTT TCP listener because this process receives no external ingress traffic"
        );
        return None;
    }
    let mut mqtt_cfg = ou_app::ingest::MqttTcpConfig::from_env(env);
    if !mqtt_cfg.enabled {
        return None;
    }
    mqtt_cfg.bind_host = config.bind_host.clone();
    Some(mqtt_cfg)
}

/// Whether `config` enables only static/file-backed documentation, API reference,
/// and install-script routes (with boot migrations off) and therefore requires no
/// PostgreSQL, ClickHouse, or Valkey connections to serve requests.
fn is_stateless_docs_only(config: &AppConfig) -> bool {
    !config.run_database_migrations_on_boot
        && !config.enabled_features.is_empty()
        && config.enabled_features.iter().all(|feature| {
            matches!(
                feature,
                FeatureSet::Docs | FeatureSet::ApiReference | FeatureSet::Install
            )
        })
}

async fn build_stateless_docs_server(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    enterprise: Enterprise,
) -> Result<(Router, Option<ou_app::Routes>), String> {
    let edition = ou_app::edition::decide(env, enterprise).map_err(|e| e.to_string())?;
    let mut docs_env = env.clone();
    if docs_env.get_non_empty("BLOB_STORE_BACKEND").is_none() {
        docs_env.set("BLOB_STORE_BACKEND", "memory");
    }
    if ou_config::is_shipped_secret_value(docs_env.get("ENCRYPTION_SECRET")) {
        docs_env.set("ENCRYPTION_SECRET", "stateless-docs-ephemeral-signing-key");
    }
    let datastores = ou_app::Datastores::connect(&docs_env, std::time::Duration::from_secs(1))
        .await
        .map_err(|e| e.to_string())?;
    let env_names: Vec<String> = std::env::vars_os()
        .map(|(name, _)| name.to_string_lossy().into_owned())
        .collect();
    let database = ou_app::database::AppDatabase::with_enterprise_env(
        &docs_env,
        &env_names,
        &datastores,
        edition.module(),
    )
    .map_err(|e| e.to_string())?;
    let signing_key = ou_app::keys::token_signing_key(&datastores.postgres, &docs_env).await?;
    let auth_settings = ou_app::auth::auth_settings(&docs_env, &env_names, &edition);
    let auth = ou_app::auth::resolver::<ou_app::datastores::AppCache>(
        auth_settings,
        datastores.postgres.clone(),
        None,
        &signing_key,
        None,
    )
    .await?;
    let files = ou_app::AppFiles::from_env(&docs_env);
    // The documentation alone serves no Admin Dashboard and reads no raise.
    let log_levels = Arc::new(ou_app::features::log_level_controller(config, &docs_env));
    let (mounted, mounts) = ou_app::features::mount(&ou_app::features::Context {
        config,
        env: &docs_env,
        env_names: &env_names,
        files: &files,
        datastores: &datastores,
        signing_key: &signing_key,
        database: &database,
        edition: &edition,
        auth: &auth,
        gate: state.gate(),
        workers: None,
        realtime: None,
        otlp: None,
        rum_metrics: None,
        mcp_broadcaster: None,
        log_levels: &log_levels,
        migrations: None,
        incoming_request_stores: None,
        mqtt_broker: None,
    });
    for missing in &mounts.not_mounted {
        if missing
            .feature_set
            .is_some_and(|fs| config.enabled_features.contains(&fs))
        {
            tracing::warn!(
                router = missing.router,
                lacks = missing.lacks,
                "stateless docs feature router was not mounted"
            );
        }
    }
    let router = ou_app::http::wrap(
        ou_runtime::build_runtime_router(state, mounted),
        &ou_app::http::HttpSettings::new(config, &docs_env),
    );
    Ok((router, None))
}

async fn build_app_server_with_context(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    enterprise: Enterprise,
    wait: DatastoreWait,
    shutdown_signal: ShutdownSignal,
    fatal_tx: Option<watch::Sender<Option<String>>>,
) -> Result<(Router, Option<ou_app::Routes>), String> {
    if config.role == AppRole::Home {
        let mut home_warnings = Vec::new();
        let home_cfg = ou_home::HomeServerConfig::from_env(
            config,
            env,
            ou_home::HomeServerConfigOverrides::default(),
            &mut home_warnings,
        );
        for warning in &home_warnings {
            tracing::warn!("{}: {}", warning.key, warning.message);
        }
        let home_state = ou_home::HomeState::new(home_cfg)?;
        return Ok((ou_home::build_home_router(home_state, state), None));
    }
    if is_stateless_docs_only(config) {
        return build_stateless_docs_server(config, env, state, enterprise).await;
    }
    // Every role needs PostgreSQL: until it answers, the log and `/status/ready`
    // say why not. The server goes on without ClickHouse and Valkey (#17777).
    let mut boot_steps = vec![datastores::postgres_step(env, wait, fatal_tx.clone())];
    let clickhouse_tables = ReleaseTables::default();
    // What OneUptime Health's "Run the migrations again" runs, where this
    // server applies them as it starts.
    let mut migrations = None;
    if config.run_database_migrations_on_boot {
        let runner = migrations_at_start::runner(env.clone(), clickhouse_tables.clone());
        migrations = Some(runner.clone());
        boot_steps.push(migrations_at_start::boot_step(
            env.clone(),
            clickhouse_tables.clone(),
            runner,
            wait,
            fatal_tx,
        ));
    } else {
        // Non-migrating runtime pods (e.g. Helm) must wait until the migrate
        // job has brought PostgreSQL to this release's schema, and must verify
        // ENCRYPTION_SECRET before mounting routes or becoming ready (#14395).
        let wait_env = env.clone();
        let wait_shutdown = shutdown_signal;
        let fatal_wait = fatal_tx.clone();
        boot_steps.push(ou_app::BootStep::new(
            "waiting for database schema migrations",
            move || {
                let env = wait_env.clone();
                let shutdown = wait_shutdown.clone();
                let fatal = fatal_wait.clone();
                async move {
                    match migrate::wait_for_schema_readiness(&env, shutdown).await {
                        Ok(report) => Ok(report),
                        Err(migrate::SchemaWaitError::TimedOut(err)) => {
                            if let Some(tx) = &fatal {
                                tx.send_replace(Some(err.clone()));
                            }
                            Err(err)
                        }
                        Err(migrate::SchemaWaitError::Cancelled) => {
                            Err("shutting down while waiting for database schema migrations"
                                .to_string())
                        }
                    }
                }
            },
        ));

        let key_env = env.clone();
        let fatal_key = fatal_tx;
        boot_steps.push(ou_app::BootStep::new(
            "verifying ENCRYPTION_SECRET",
            move || {
                let env = key_env.clone();
                let fatal = fatal_key.clone();
                async move {
                    match migrate::check_encryption_key_at_boot(&env).await {
                        Ok(report) => Ok(report),
                        Err(migrate::KeyCheckBootError::Transient(err)) => Err(err),
                        Err(migrate::KeyCheckBootError::Mismatch(err)) => {
                            if let Some(tx) = &fatal {
                                tx.send_replace(Some(err.clone()));
                            }
                            Err(err)
                        }
                    }
                }
            },
        ));

        if runs_startup_migrations_at_boot(config) {
            boot_steps.push(startup_migrations_boot_step(env.clone()));
        }
        // The migrate job brings ClickHouse's tables to this release. While
        // ClickHouse is away, the log says why.
        let clickhouse_env = env.clone();
        tokio::spawn(async move {
            datastores::until_clickhouse_is_there(&clickhouse_env).await;
        });
    }
    let server = ou_app::compose(ou_app::ServerInputs {
        config,
        env,
        env_names: std::env::vars_os()
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect(),
        runtime: state,
        files: ou_app::AppFiles::from_env(env),
        boot_steps,
        boot_policy: ou_app::BootPolicy::default(),
        datastore_wait: wait.time_for(datastores::VALKEY_HAS),
        clickhouse_tables,
        health_interval: std::time::Duration::from_secs(5),
        // None from the Community build, which nothing in ee/ is linked
        // into: it runs the Community Edition, and refuses to start where
        // Node's Community image does. The Enterprise build passes its module.
        enterprise,
        migrations,
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok((server.router, Some(server.routes)))
}

/// [`build_app_server_with_context`] for a server that may be told to stop
/// meanwhile: `None` then.
async fn build_app_server_for_serve(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    enterprise: Enterprise,
    shutdown_signal: ShutdownSignal,
    fatal_tx: watch::Sender<Option<String>>,
) -> Result<Option<(Router, Option<ou_app::Routes>)>, String> {
    let composed = build_app_server_with_context(
        config,
        env,
        state,
        enterprise,
        // One wait for all the datastores: DATASTORE_BOOT_WAIT_TIMEOUT_MS bounds it.
        DatastoreWait::from_env(env),
        shutdown_signal.clone(),
        Some(fatal_tx),
    );
    tokio::select! {
        () = shutdown_signal.wait() => Ok(None),
        composed = composed => composed.map(Some),
    }
}

/// Whether this process runs the startup migrations at its start besides the
/// migrations' own run: one that runs the workers (Node's `WorkersFeatureSet`)
/// and not the migrations, as Node's ran them at every start of every process
/// with the workers. One that runs the migrations runs them with those.
fn runs_startup_migrations_at_boot(config: &AppConfig) -> bool {
    !config.run_database_migrations_on_boot && config.is_feature_enabled(FeatureSet::Workers)
}

/// The boot step that starts the startup migrations, once the schema is this
/// release's and ENCRYPTION_SECRET reads the database: in the background, as
/// Node started them, so neither a slow one nor another replica holding their
/// lock keeps the routes closed. What fails is said and recorded; the process
/// goes on.
fn startup_migrations_boot_step(env: EnvSource) -> ou_app::BootStep {
    ou_app::BootStep::new("starting the startup migrations", move || {
        let env = env.clone();
        async move {
            tokio::spawn(async move {
                if let Err(err) = migrate::run_startup_migrations_at_boot(&env).await {
                    tracing::error!("Error running startup migrations");
                    tracing::error!("{err}");
                }
            });
            Ok("the startup migrations run in the background".to_string())
        }
    })
}

/// How long a client has to send a request's head, as Node's `headersTimeout` gave it: 76
/// seconds, above the 60 seconds NGINX keeps an idle upstream connection open, so the server is
/// never the side that closes a reused connection first. A connection that sends no complete
/// request head in that time, idle between requests too, is closed. Only a request's head is
/// timed, never a response, so a live stream or a WebSocket stays open as long as it runs.
pub const HTTP_HEADER_READ_TIMEOUT: Duration = Duration::from_secs(76);

/// Serves `router` on `listener` until `shutdown_signal` fires, then waits at
/// most `drain_timeout` for in-flight connections to finish before aborting
/// lingering connections (such as a half-sent HTTP request that would
/// otherwise hold `axum::serve`'s graceful shutdown forever, `#13914`).
pub async fn serve_router_with_bounded_drain(
    listener: TcpListener,
    router: Router,
    shutdown_signal: ou_runtime::ShutdownSignal,
    drain_timeout: Duration,
) {
    serve_router_with_timeouts(
        listener,
        router,
        shutdown_signal,
        drain_timeout,
        HTTP_HEADER_READ_TIMEOUT,
    )
    .await;
}

/// [`serve_router_with_bounded_drain`], closing a connection that sends no complete request
/// head within `header_read_timeout`.
pub async fn serve_router_with_timeouts(
    listener: TcpListener,
    router: Router,
    shutdown_signal: ou_runtime::ShutdownSignal,
    drain_timeout: Duration,
    header_read_timeout: Duration,
) {
    let serve_shutdown = shutdown_signal.clone();
    let mut server_task = tokio::spawn(async move {
        serve_http(listener, router, serve_shutdown, header_read_timeout).await;
    });

    tokio::select! {
        _ = &mut server_task => {}
        () = shutdown_signal.wait() => {
            if tokio::time::timeout(drain_timeout, &mut server_task)
                .await
                .is_err()
            {
                tracing::warn!(
                    drain_ms = drain_timeout.as_millis() as u64,
                    "HTTP server did not finish draining within timeout; cutting remaining connections"
                );
                server_task.abort();
                let _ = server_task.await;
            }
        }
    }
}

/// `axum::serve`, with a timer for each HTTP/1 connection so a request's head is read within
/// `header_read_timeout`: accepts connections until `shutdown_signal` fires, then tells each
/// to finish what it is doing and waits for them, and for the requests whose client left
/// ([`AtWork`]).
///
/// When this process may open no more files, the connections that only wait for a next request
/// are closed, and the others once their request is answered, so whoever comes next is served:
/// the health check among them (#17245). One that was let in a moment ago has yet to ask, and
/// keeps its place until room is needed once more, a second later.
async fn serve_http(
    listener: TcpListener,
    router: Router,
    shutdown_signal: ou_runtime::ShutdownSignal,
    header_read_timeout: Duration,
) {
    let (signal_tx, signal_rx) = watch::channel(());
    tokio::spawn(async move {
        shutdown_signal.wait().await;
        drop(signal_rx);
    });
    let (close_tx, close_rx) = watch::channel(());
    let (make_room, _) = watch::channel(());
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                // A client that comes over IPv4 is told by its IPv4 address, also where the port
                // takes both.
                Ok((stream, peer)) => (
                    stream,
                    SocketAddr::new(peer.ip().to_canonical(), peer.port()),
                ),
                Err(error) => {
                    if is_out_of_files(&error) {
                        make_room.send_replace(());
                    }
                    handle_accept_error(error).await;
                    continue;
                }
            },
            () = signal_tx.closed() => break,
        };
        let signal_tx = signal_tx.clone();
        let mut room_is_needed = make_room.subscribe();
        let close_rx = close_rx.clone();
        let at_work = AtWork::new(close_rx.clone());
        let has_asked = Arc::new(AtomicBool::new(false));
        let asks = Arc::clone(&has_asked);
        let service = TowerToHyperService::new(router.clone().map_request(
            move |mut request: http::Request<Incoming>| {
                asks.store(true, Ordering::Relaxed);
                request.extensions_mut().insert(ConnectInfo(peer));
                request.extensions_mut().insert(at_work.clone());
                request.map(axum::body::Body::new)
            },
        ));
        tokio::spawn(async move {
            let mut builder = ConnectionBuilder::new(TokioExecutor::new());
            builder
                .http1()
                .timer(TokioTimer::new())
                .header_read_timeout(header_read_timeout);
            // The CONNECT protocol, for WebSockets over HTTP/2.
            builder.http2().enable_connect_protocol();
            let connection = builder.serve_connection_with_upgrades(TokioIo::new(stream), service);
            let mut connection = std::pin::pin!(connection);
            let mut asked_to_finish = false;
            let mut was_spared = false;
            loop {
                tokio::select! {
                    _ = connection.as_mut() => break,
                    () = signal_tx.closed(), if !asked_to_finish => {
                        asked_to_finish = true;
                        connection.as_mut().graceful_shutdown();
                    }
                    Ok(()) = room_is_needed.changed(), if !asked_to_finish => {
                        if has_asked.load(Ordering::Relaxed) || was_spared {
                            asked_to_finish = true;
                            connection.as_mut().graceful_shutdown();
                        }
                        was_spared = true;
                    }
                }
            }
            drop(close_rx);
        });
    }
    drop(close_rx);
    drop(listener);
    close_tx.closed().await;
}

/// Whether accepting failed as this process, or the whole system, may open no more files.
fn is_out_of_files(error: &std::io::Error) -> bool {
    /// `ENFILE`: the system's limit.
    const SYSTEM: i32 = 23;
    /// `EMFILE`: the process's own.
    const PROCESS: i32 = 24;
    matches!(error.raw_os_error(), Some(SYSTEM | PROCESS))
}

/// What `axum::serve` does when accepting fails: a client that went away is no error, and
/// anything else (no file descriptors left) is told and waited out a second.
async fn handle_accept_error(error: std::io::Error) {
    if matches!(
        error.kind(),
        std::io::ErrorKind::ConnectionRefused
            | std::io::ErrorKind::ConnectionAborted
            | std::io::ErrorKind::ConnectionReset
    ) {
        return;
    }
    tracing::error!(%error, "the HTTP server could not accept a connection");
    tokio::time::sleep(Duration::from_secs(1)).await;
}

/// Distinguishes a failure already recorded via [`ou_app::record_fatal_end`] inside
/// [`serve_with_shutdown_and_drain_inner`] from a pre-serve failure so `run_args`
/// never writes a duplicate `FailedToStart` entry over a recorded `Crashed` or `FailedToStart`.
#[derive(Debug)]
enum ServeFailure {
    Recorded(String),
    Unrecorded(String),
}

#[cfg(test)]
impl ServeFailure {
    fn into_message(self) -> String {
        match self {
            Self::Recorded(msg) | Self::Unrecorded(msg) => msg,
        }
    }
}

async fn serve_with_shutdown_inner(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    shutdown_signal: ou_runtime::ShutdownSignal,
    enterprise: Enterprise,
) -> Result<String, ServeFailure> {
    let drain_timeout = handler_drain_timeout(config, env);
    serve_with_shutdown_and_drain_inner(
        config,
        env,
        state,
        shutdown_signal,
        enterprise,
        drain_timeout,
    )
    .await
}

/// Checks that configured fixed OTLP gRPC and MQTT TCP ports can be bound before
/// entering the HTTP serve loop so port conflicts fail fast at startup (`#16152`).
async fn verify_auxiliary_listener_binds(
    grpc_addr: Option<SocketAddr>,
    mqtt_cfg: Option<&ou_app::ingest::MqttTcpConfig>,
) -> Result<(), String> {
    if let Some(addr) = grpc_addr.filter(|addr| addr.port() != 0) {
        let listener = listen(&addr.ip().to_string(), addr.port())
            .await
            .map_err(|e| format!("failed to bind OTLP gRPC listener {addr}: {e}"))?;
        drop(listener);
    }
    if let Some(cfg) = mqtt_cfg.filter(|cfg| cfg.port != 0) {
        let listener = listen(&cfg.bind_host, cfg.port).await.map_err(|e| {
            let bind_addr = address(&cfg.bind_host, cfg.port);
            format!("failed to bind MQTT TCP listener {bind_addr}: {e}")
        })?;
        drop(listener);
    }
    Ok(())
}

/// How long one part of the shutdown - the open HTTP connections, the
/// OTLP/gRPC and MQTT listeners - may take: `GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS`,
/// never past the whole shutdown's deadline, else [`HTTP_DRAIN_TIMEOUT`] (#14400).
fn handler_drain_timeout(config: &AppConfig, env: &EnvSource) -> Duration {
    let mut warnings = Vec::new();
    let ms = ou_config::graceful_shutdown_handler_timeout_ms(
        env,
        config.graceful_shutdown_timeout_ms,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    ms.map_or(HTTP_DRAIN_TIMEOUT, Duration::from_millis)
}

/// `GRPC_MAX_CONCURRENT_STREAMS`: the streams one OTLP/gRPC connection may
/// have open at once, with a warning at start for a value it does not take.
fn otlp_grpc_max_concurrent_streams(env: &EnvSource) -> u32 {
    let mut warnings = Vec::new();
    let streams = ou_telemetry::grpc_max_concurrent_streams(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    streams
}

fn spawn_otlp_grpc_task(
    grpc_addr: std::net::SocketAddr,
    grpc_streams: u32,
    mut routes_wait: watch::Receiver<Option<ou_app::Routes>>,
    internal_shutdown: &ShutdownController,
    fatal_tx: watch::Sender<Option<String>>,
) -> tokio::task::JoinHandle<Result<(), String>> {
    let wait_routes_shutdown = internal_shutdown.subscribe();
    let wait_otlp_shutdown = internal_shutdown.subscribe();
    let run_shutdown = internal_shutdown.subscribe();
    tokio::spawn(async move {
        let routes = tokio::select! {
            res = routes_wait.wait_for(Option::is_some) => match res {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            },
            () = wait_routes_shutdown.wait() => None,
        };
        let Some(routes) = routes else {
            return Ok::<(), String>(());
        };
        let mut otlp_rx = routes.subscribe_otlp_service();
        let service = tokio::select! {
            res = otlp_rx.wait_for(Option::is_some) => match res {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            },
            () = wait_otlp_shutdown.wait() => None,
        };
        let Some(service) = service else {
            return Ok::<(), String>(());
        };
        let handle =
            ou_telemetry::spawn_production_otlp_grpc_server(grpc_addr, service, grpc_streams)
                .await
                .map_err(|e| {
                    let msg = format!("failed to bind OTLP gRPC listener {grpc_addr}: {e}");
                    tracing::error!("{msg}");
                    fatal_tx.send_replace(Some(msg.clone()));
                    msg
                })?;
        let bound = handle.local_addr;
        tracing::info!(%bound, "OTLP gRPC server listening");
        run_shutdown.wait().await;
        handle.shutdown().await;
        tracing::info!(%bound, "OTLP gRPC server stopped");
        Ok(())
    })
}

fn spawn_mqtt_tcp_task(
    mqtt_cfg: ou_app::ingest::MqttTcpConfig,
    mut routes_wait: watch::Receiver<Option<ou_app::Routes>>,
    internal_shutdown: &ShutdownController,
    fatal_tx: watch::Sender<Option<String>>,
) -> tokio::task::JoinHandle<Result<(), String>> {
    let wait_routes_shutdown = internal_shutdown.subscribe();
    let wait_mqtt_shutdown = internal_shutdown.subscribe();
    let run_shutdown = internal_shutdown.subscribe();
    tokio::spawn(async move {
        let routes = tokio::select! {
            res = routes_wait.wait_for(Option::is_some) => match res {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            },
            () = wait_routes_shutdown.wait() => None,
        };
        let Some(routes) = routes else {
            return Ok::<(), String>(());
        };
        let mut mqtt_rx = routes.subscribe_mqtt_broker();
        let broker = tokio::select! {
            res = mqtt_rx.wait_for(Option::is_some) => match res {
                Ok(guard) => guard.clone(),
                Err(_) => None,
            },
            () = wait_mqtt_shutdown.wait() => None,
        };
        let Some(broker) = broker else {
            return Ok::<(), String>(());
        };
        let handle = broker.spawn_tcp_server(&mqtt_cfg).await.map_err(|e| {
            let bind_addr = address(&mqtt_cfg.bind_host, mqtt_cfg.port);
            let msg = format!("failed to bind MQTT TCP listener {bind_addr}: {e}");
            tracing::error!("{msg}");
            fatal_tx.send_replace(Some(msg.clone()));
            msg
        })?;
        let Some(handle) = handle else {
            return Ok::<(), String>(());
        };
        let bound = handle.local_addr();
        tracing::info!(%bound, "MQTT v3.1.1 TCP ingest server listening");
        run_shutdown.wait().await;
        if let Err(err) = handle.shutdown().await {
            tracing::warn!(%bound, error = %err, "MQTT v3.1.1 TCP ingest server shutdown error");
        }
        tracing::info!(%bound, "MQTT v3.1.1 TCP ingest server stopped");
        Ok(())
    })
}

async fn drain_auxiliary_listener(
    task: Option<tokio::task::JoinHandle<Result<(), String>>>,
    label: &str,
    budget: &GracefulShutdownBudget,
    drain_timeout: Duration,
) -> Option<String> {
    let mut task = task?;
    let task_budget = budget
        .tier_budget(Duration::ZERO, Some(drain_timeout))
        .max(Duration::from_millis(50));
    match tokio::time::timeout(task_budget, &mut task).await {
        Ok(Ok(Ok(()))) => None,
        Ok(Ok(Err(err))) => Some(err),
        Ok(Err(err)) => Some(format!("{label} task failed: {err}")),
        Err(_) => {
            tracing::warn!(
                drain_ms = u64::try_from(task_budget.as_millis()).unwrap_or(u64::MAX),
                "{label} did not finish draining within timeout; aborting task"
            );
            task.abort();
            let _ = task.await;
            None
        }
    }
}

async fn serve_with_shutdown_and_drain_inner(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    shutdown_signal: ShutdownSignal,
    enterprise: Enterprise,
    drain_timeout: Duration,
) -> Result<String, ServeFailure> {
    let grpc_addr = otlp_grpc_bind_addr(config, env).map_err(ServeFailure::Unrecorded)?;
    let grpc_streams = grpc_addr.map(|_| otlp_grpc_max_concurrent_streams(env));
    let mqtt_cfg = mqtt_tcp_config(config, env);
    if config.role != AppRole::Home {
        let _ = ou_app::edition::decide(env, enterprise.clone())
            .map_err(|e| ServeFailure::Unrecorded(e.to_string()))?;
    }
    verify_auxiliary_listener_binds(grpc_addr, mqtt_cfg.as_ref())
        .await
        .map_err(ServeFailure::Unrecorded)?;

    let is_beside_another = beside::another_serves(env, config.port).await;
    let open_to = if is_beside_another {
        beside::THIS_CONTAINER
    } else {
        &config.bind_host
    };
    let addr = address(open_to, config.port);
    let listener = listen(open_to, config.port)
        .await
        .map_err(|e| ServeFailure::Unrecorded(format!("failed to bind {addr}: {e}")))?;
    let local_addr = listener.local_addr().map_or(addr, |a| a.to_string());
    tracing::info!(role = %config.role, %local_addr, "oneuptime server listening");

    let (active_router_tx, active_router_rx) = watch::channel::<Option<Router>>(None);
    let (routes_tx, routes_rx) = watch::channel::<Option<ou_app::Routes>>(None);
    let (fatal_tx, fatal_rx) = watch::channel::<Option<String>>(None);
    let overall_timeout = Duration::from_millis(config.graceful_shutdown_timeout_ms);
    let internal_shutdown = Arc::new(ShutdownController::new());
    let shutdown_budget: Arc<Mutex<Option<GracefulShutdownBudget>>> = Arc::new(Mutex::new(None));

    let gate_shutdown = shutdown_signal;
    let gate_ref = state.gate().clone();
    let internal_for_gate = Arc::clone(&internal_shutdown);
    let budget_for_gate = Arc::clone(&shutdown_budget);
    let mut fatal_for_gate = fatal_rx.clone();
    // A panic ends the request or the job it is in, and the server goes on, unless what
    // panicked is a task it cannot do without: then it ends as on a fatal error, sooner.
    faults::keep_running();
    let fault_fatal = fatal_tx.clone();
    let fault_task = tokio::spawn(async move {
        let reason = faults::stopping().await;
        faults::exit_when_overdue();
        fault_fatal.send_replace(Some(reason));
    });
    let gate_task = tokio::spawn(essential("The server's shutdown", async move {
        tokio::select! {
            () = gate_shutdown.wait() => {
                *budget_for_gate.lock().await = Some(GracefulShutdownBudget::start(overall_timeout));
                internal_for_gate.trigger(&gate_ref);
            }
            () = async {
                if fatal_for_gate.wait_for(Option::is_some).await.is_err() {
                    std::future::pending::<()>().await;
                }
            } => {
                let within = if faults::is_stopping() {
                    overall_timeout.min(FAULT_EXIT_DEADLINE)
                } else {
                    overall_timeout
                };
                *budget_for_gate.lock().await = Some(GracefulShutdownBudget::start(within));
                internal_for_gate.trigger(&gate_ref);
            }
        }
    }));

    let boot_router = ou_runtime::build_runtime_router(state.clone(), Router::new());
    let swappable_router =
        ou_app::features::swappable_router(boot_router, active_router_rx.clone());

    // OneUptime's own metrics, sent over OTLP and served for Prometheus, as each Node App
    // process sent and served them (#14608): from the start, so `/metrics` on
    // OPENTELEMETRY_PROMETHEUS_PORT answers while the server boots.
    let own_telemetry = ou_app::own_telemetry::OwnTelemetry::from_env(
        env,
        &config.bind_host,
        if config.role == AppRole::Home {
            "home"
        } else {
            "api"
        },
    );
    let mut own_telemetry_task = tokio::spawn(essential(
        "OneUptime's telemetry about itself",
        own_telemetry.run(
            state.clone(),
            routes_rx.clone(),
            internal_shutdown.subscribe(),
        ),
    ));

    // If Valkey is configured, label the startup gate immediately so the very
    // first `/status/ready` probe names Valkey while connecting.
    let initial_valkey = (config.role != AppRole::Home
        && !is_stateless_docs_only(config)
        && config.has_valkey_configured())
    .then(|| CacheMode::from_env(env).ok())
    .flatten();
    if matches!(initial_valkey, Some(CacheMode::Valkey { .. })) {
        state.gate().set_waiting_for(Datastore::Valkey.name());
    }

    let compose_config = config.clone();
    let compose_env = env.clone();
    let compose_state = state.clone();
    let compose_shutdown = internal_shutdown.subscribe();
    let compose_fatal = fatal_tx.clone();
    let ready_opened = Arc::new(AtomicBool::new(false));
    let compose_ready = Arc::clone(&ready_opened);
    let compose_task = tokio::spawn(essential("The server's start", async move {
        let result = build_app_server_for_serve(
            &compose_config,
            &compose_env,
            compose_state.clone(),
            enterprise,
            compose_shutdown,
            compose_fatal.clone(),
        )
        .await;
        match result {
            Ok(Some((router, routes))) => {
                active_router_tx.send_replace(Some(router));
                routes_tx.send_replace(routes);
                if compose_state.gate().state() != GateState::ShuttingDown {
                    compose_ready.store(true, Ordering::Release);
                    compose_state.gate().open();
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(%err, "fatal server boot error");
                compose_fatal.send_replace(Some(err));
            }
        }
    }));

    let grpc_task = grpc_addr.zip(grpc_streams).map(|(addr, streams)| {
        spawn_otlp_grpc_task(
            addr,
            streams,
            routes_rx.clone(),
            &internal_shutdown,
            fatal_tx.clone(),
        )
    });
    let mqtt_task = mqtt_cfg.map(|cfg| {
        spawn_mqtt_tcp_task(cfg, routes_rx.clone(), &internal_shutdown, fatal_tx.clone())
    });

    let listener = if is_beside_another {
        beside::open_once_ready(
            config,
            listener,
            swappable_router.clone(),
            active_router_rx,
            internal_shutdown.subscribe(),
        )
        .await
    } else {
        Ok(listener)
    };
    let refusing = match listener {
        Ok(listener) => {
            serve_router_with_bounded_drain(
                listener,
                swappable_router,
                internal_shutdown.subscribe(),
                drain_timeout,
            )
            .await;
            Some(tokio::spawn(beside::refuse_for_a_while(
                env.clone(),
                config.port,
            )))
        }
        Err(error) => {
            fatal_tx.send_replace(Some(error));
            internal_shutdown.trigger(state.gate());
            None
        }
    };
    gate_task.abort();
    fault_task.abort();
    compose_task.abort();
    let _ = compose_task.await;

    let budget = shutdown_budget
        .lock()
        .await
        .unwrap_or_else(|| GracefulShutdownBudget::start(overall_timeout));

    let grpc_error =
        drain_auxiliary_listener(grpc_task, "OTLP gRPC server", &budget, drain_timeout).await;
    let mqtt_error =
        drain_auxiliary_listener(mqtt_task, "MQTT TCP server", &budget, drain_timeout).await;

    // A boot that failed, or a server that ends on an error, says how with
    // the error's first line before it stops (Node's `recordFailedStart` and
    // `recordCrash`, #12763): before the background tasks drain, which would
    // say it stopped. A server that was serving crashed; one whose routes
    // were never mounted failed to start (#16152).
    let fatal = fatal_rx.borrow().clone().or(grpc_error).or(mqtt_error);
    let routes = routes_rx.borrow().clone();
    if let Some(error) = fatal.as_deref() {
        let was_serving = routes.as_ref().map_or_else(
            || ready_opened.load(Ordering::Acquire),
            |r| r.mounts().is_some(),
        );
        let end = if was_serving {
            ou_app::FatalEnd::Crashed
        } else {
            ou_app::FatalEnd::FailedToStart
        };
        ou_app::record_fatal_end(env, config.role.as_str(), &env.app_version(), end, error).await;
    }
    if let Some(routes) = routes {
        let drain_budget = budget.remaining().max(Duration::from_millis(100));
        let _ = routes.drain_background_tasks(drain_budget).await;
    }

    // Last, as Node's telemetry tier: the metrics recorded since the last send go out
    // within what is left of the budget.
    let telemetry_budget = budget
        .remaining()
        .min(OWN_TELEMETRY_FLUSH_TIMEOUT)
        .max(Duration::from_millis(100));
    if tokio::time::timeout(telemetry_budget, &mut own_telemetry_task)
        .await
        .is_err()
    {
        own_telemetry_task.abort();
        let _ = own_telemetry_task.await;
    }
    if let Some(refusing) = refusing {
        let _ = refusing.await;
    }

    if let Some(fatal) = fatal {
        return Err(ServeFailure::Recorded(fatal));
    }

    Ok(format!("stopped {local_addr}"))
}

/// Rewrites the legacy Node container command `oneuptime npm run migrate [...]`
/// (invoked by 18.7.0 `Scripts/Install/Upgrade.js` and `restore.sh`) to
/// `oneuptime migrate [...]` so in-place upgrades from Node releases succeed (`#14395`).
pub fn normalize_legacy_npm_migrate_args(args: Vec<OsString>) -> (Vec<OsString>, bool) {
    let is_npm_run_migrate = args.get(1).and_then(|arg| arg.to_str()) == Some("npm")
        && args.get(2).and_then(|arg| arg.to_str()) == Some("run")
        && args.get(3).and_then(|arg| arg.to_str()) == Some("migrate");
    if !is_npm_run_migrate {
        return (args, false);
    }
    let mut out = Vec::with_capacity(args.len().saturating_sub(2));
    if let Some(bin) = args.first() {
        out.push(bin.clone());
    }
    out.push(OsString::from("migrate"));
    let mut rest = args.into_iter().skip(4).peekable();
    if rest.peek().and_then(|arg| arg.to_str()) == Some("--") {
        let _ = rest.next();
    }
    out.extend(rest);
    (out, true)
}

/// Parses CLI + environment and executes `oneuptime` with a caller-supplied shutdown controller.
pub async fn run_cli_with_shutdown<I, T>(
    args: I,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
    enterprise: Enterprise,
) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    run_args(
        args.into_iter().map(Into::into).collect(),
        env,
        shutdown,
        enterprise,
    )
    .await
}

/// `run_cli_with_shutdown` once its arguments are collected, so there is one
/// copy of it however many kinds of argument list call it.
async fn run_args(
    args: Vec<OsString>,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
    enterprise: Enterprise,
) -> Result<String, String> {
    let (args, legacy_npm_migrate) = normalize_legacy_npm_migrate_args(args);
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        // Its help or its version, which somebody asked for, is an answer and no error.
        Err(asked) if !asked.use_stderr() => return Ok(asked.to_string()),
        Err(wrong) => return Err(wrong.to_string()),
    };
    if cli.command.as_ref().is_some_and(ops::is_ops_command) {
        return Err(ops::refused());
    }
    let _ = format!("{cli:?}");
    if let Some(Command::Generate(ref args)) = cli.command {
        return ou_codegen::run_generate(args).map_err(|e| e.to_string());
    }
    if let Some(Command::Lookup { name_or_address }) = &cli.command {
        return ou_probe::discovery::look_up(name_or_address).await;
    }
    if let Some(ref env_file) = cli.env_file {
        env.load_dotenv_file(env_file).map_err(|e| e.to_string())?;
    }
    env.expand_secret_files().map_err(|e| e.to_string())?;

    let role_override = match cli.role {
        Some(ref raw) => {
            Some(AppRole::parse(raw).ok_or_else(|| format!("invalid --role value '{raw}'"))?)
        }
        None => None,
    };

    let config = AppConfig::from_env(env, role_override, cli.port).map_err(|e| e.to_string())?;
    // A command that prints a report keeps standard output for it.
    let logs = if cli.command.is_some() || cli.check_config {
        LogStream::Stderr
    } else {
        // What runs on does not wait for whoever reads its log.
        printing::start_thread();
        LogStream::Stdout
    };
    let app_name = match config.role {
        AppRole::Home => "home",
        AppRole::Probe => "probe",
        _ => "api",
    };
    init_tracing(LogOutput {
        service: match cli.command {
            Some(Command::Migrate { .. }) => "migrate",
            _ => app_name,
        },
        json: config.json_logs,
        stream: logs,
    });
    ou_http_kit::warn_if_nothing_is_checked();
    if legacy_npm_migrate {
        tracing::info!(
            "Received legacy 'npm run migrate' invocation (from an older Node release upgrade or restore script); routing to 'oneuptime migrate'."
        );
    }

    if let Some(Command::Migrate {
        dry_run,
        allow_major_skip,
        check_connection,
    }) = cli.command
    {
        if check_connection {
            return migrate::check_connection(env).await;
        }
        return migrate::run_migrate(
            env,
            migrate::MigrateOptions {
                dry_run,
                allow_major_skip,
                in_server: false,
            },
        )
        .await;
    }
    if let Some(Command::RecoverAdmin { email }) = &cli.command {
        return ou_app::recover_admin::recover_admin(&config, env, enterprise, email).await;
    }

    if cli.check_config {
        return Ok(serde_json::to_string(&config).unwrap_or_default());
    }

    // Each setting read from a file, with the file: the hardening guide has people look for it.
    for read in env.secret_files_read() {
        tracing::info!("{read}");
    }
    // Each setting set here that nothing reads, named once as the server or
    // the probe starts (#14400): it does nothing, and nothing else says so.
    // And each switch that is neither true nor false: its default is used.
    let not_as_set = ou_config::settings_set_and_not_read(env)
        .into_iter()
        .chain(ou_config::switches_not_understood(env));
    for warning in not_as_set {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }

    let commit = env
        .get_non_empty("GIT_SHA")
        .unwrap_or_else(|| "dev".to_string());
    // `/version` says the release the image runs (APP_VERSION), as Node's did (#14399).
    let state = RuntimeState::new(
        app_name,
        config.product_name.clone(),
        env.app_version(),
        commit,
    );
    let signal = shutdown.subscribe();

    if config.role == AppRole::Probe {
        let probe_cfg =
            ou_probe::config::ProbeConfig::from_env(env, cli.port).map_err(|e| e.to_string())?;
        // A panic ends the check it is in, and the probe goes on with the other monitors.
        faults::keep_running_as("probe");
        return Box::pin(ou_probe::daemon::run_probe_daemon_with_shutdown(
            probe_cfg, state, signal,
        ))
        .await;
    }

    // The secrets still at a value the repository ships, said once as the
    // server starts (Node's StartServer.init and App/Index.ts); not by the
    // marketing site or the docs-only server, which use none of them.
    if config.role != AppRole::Home && !is_stateless_docs_only(&config) {
        boot_warnings::log_shipped_secret_warnings(env);
    }

    match serve_with_shutdown_inner(&config, env, state, signal, enterprise).await {
        Ok(addr) => Ok(addr),
        Err(ServeFailure::Recorded(error)) => Err(error),
        Err(ServeFailure::Unrecorded(error)) => {
            // A boot that failed before the server composed - its port taken, its
            // edition refused - says so once (`recordFailedStart`), without overwriting
            // a failure already recorded inside `serve_with_shutdown_and_drain_inner` (#16152).
            ou_app::record_fatal_end(
                env,
                config.role.as_str(),
                &env.app_version(),
                ou_app::FatalEnd::FailedToStart,
                &error,
            )
            .await;
            Err(error)
        }
    }
}

/// Waits for either `SIGINT` (Ctrl-C) or `SIGTERM` (on Unix).
async fn wait_for_os_shutdown_signal() {
    #[cfg(unix)]
    {
        let ctrl_c = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        let terminate = async {
            if let Ok(mut sigterm) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                let _ = sigterm.recv().await;
            } else {
                std::future::pending::<()>().await;
            }
        };
        tokio::select! {
            () = ctrl_c => {}
            () = terminate => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Parses CLI + environment and executes `oneuptime` wired to OS SIGINT/SIGTERM shutdown.
pub async fn run_cli<I, T>(
    args: I,
    env: &mut EnvSource,
    enterprise: Enterprise,
) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let shutdown = Arc::new(ShutdownController::new());
    let signal_shutdown = Arc::clone(&shutdown);
    let signal_task = tokio::spawn(async move {
        wait_for_os_shutdown_signal().await;
        let gate = StartupGate::new("OneUptime", "shutdown");
        signal_shutdown.trigger(&gate);
    });
    let result = run_cli_with_shutdown(args, env, shutdown, enterprise).await;
    signal_task.abort();
    result
}

/// Runs the `oneuptime` binary: its ou-ops command, else its server or
/// subcommand, as the process's arguments and environment say. `enterprise`
/// is the Enterprise module the build has, if any, from which (with the
/// environment) the server decides its edition.
pub fn run(enterprise: Enterprise) -> ExitCode {
    ou_runtime::start_program();
    // Before there is a thread that could read the environment while the file's settings are put
    // into it.
    let env =
        env_file(std::env::args_os().collect()).map(|file| EnvSource::from_process_env_and(&file));
    run_in_runtime(env, enterprise)
}

/// The file whose settings the server, the probe, `migrate` or `recover-admin` is told to take
/// (`--env-file`): no other command takes any.
fn env_file(args: Vec<OsString>) -> Option<PathBuf> {
    let (args, _) = normalize_legacy_npm_migrate_args(args);
    let cli = Cli::try_parse_from(args).ok()?;
    let takes_settings = matches!(
        cli.command,
        None | Some(Command::Migrate { .. } | Command::RecoverAdmin { .. })
    );
    cli.env_file.filter(|_| takes_settings)
}

/// The stack each thread of the server may use.
///
/// An `async` call stands on the stack of the thread that waits for it. Whoever creates a record
/// waits for all it brings about - its rules, its episode, its pages and messages - so all of
/// that stands on one stack, and a thread that runs out of its stack ends the whole server.
/// Tokio's default is 2 MiB, and an incident of a silent monitor was seen to use 2.2 MiB in a
/// build without optimizations. Only what is used of a stack takes memory.
const THREAD_STACK_BYTES: usize = 8 * 1024 * 1024;

/// What the program runs in: tokio, with [`THREAD_STACK_BYTES`] of stack for each thread.
fn server_runtime() -> std::io::Result<Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(THREAD_STACK_BYTES)
        .build()
}

/// [`run`], with `env` for the process's environment where a file's settings were added to it.
fn run_in_runtime(env: Option<Result<EnvSource, ConfigError>>, enterprise: Enterprise) -> ExitCode {
    match server_runtime() {
        Ok(runtime) => runtime.block_on(run_program(env, enterprise)),
        Err(err) => {
            let err = format!("OneUptime could not start its threads: {err}");
            print_last(LogStream::Stderr, &err);
            ExitCode::FAILURE
        }
    }
}

async fn run_program(
    env: Option<Result<EnvSource, ConfigError>>,
    enterprise: Enterprise,
) -> ExitCode {
    // One database, read for another process of this server: it needs no setting.
    let first = std::env::args_os().nth(1);
    if first.as_deref() == Some(OsStr::new(ou_oracle_reader::READ_ORACLE_FLAG)) {
        return ou_oracle_reader::read_oracle();
    }
    // One logo, drawn for the emails of another process of this server: neither does it.
    if first.as_deref() == Some(OsStr::new(email_logos::DRAW_LOGO_FLAG)) {
        return email_logos::draw_logo();
    }
    if let Some(code) = ops::run_ops_command(std::env::args_os().collect()).await {
        return ExitCode::from(code);
    }
    // This is a server process: it keeps its record for Health > Processes,
    // as a test's composition does not (#14998).
    ou_app::record_this_process();
    email_logos::draw_logos_with_this_program();
    let mut env = env.unwrap_or_else(EnvSource::from_process_env);
    match &mut env {
        Ok(env) => match run_cli(std::env::args_os(), env, enterprise).await {
            Ok(output) => {
                print_last(LogStream::Stdout, &output);
                ExitCode::SUCCESS
            }
            Err(err) => {
                print_last(LogStream::Stderr, &err);
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            print_last(LogStream::Stderr, &err.to_string());
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::routing::get;
    use axum::Json;
    use http_body_util::BodyExt;
    use serde_json::json;
    use std::future::IntoFuture;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tower::ServiceExt;

    /// Builds the Axum router for the configured `oneuptime` server role: the
    /// home role's site, or the routers `ou_app` composes for the role's
    /// feature sets on the datastores `env` names, applying the schema
    /// migrations first when `RUN_DATABASE_MIGRATIONS_ON_BOOT` asks for it.
    async fn build_app_router(
        config: &AppConfig,
        env: &EnvSource,
        state: RuntimeState,
        enterprise: Enterprise,
    ) -> Result<Router, String> {
        let shutdown = Arc::new(ShutdownController::new());
        let signal = shutdown.subscribe();
        let keep = Arc::clone(&shutdown);
        let mut boot_router = build_app_server_with_context(
            config,
            env,
            state,
            enterprise,
            DatastoreWait::from_env(env),
            signal,
            None,
        )
        .await
        .map(|(router, _)| router)?;
        // Keep the shutdown sender alive for as long as the returned router lives
        // so non-migrating boot steps do not observe spurious cancellation.
        boot_router = boot_router.layer(axum::Extension(keep));
        Ok(boot_router)
    }

    /// Binds and serves the `oneuptime` HTTP server (and the native OTLP/gRPC
    /// server when `FeatureSet::Telemetry` and an OTLP gRPC port are configured)
    /// until `shutdown_signal` fires, enforcing [`HTTP_DRAIN_TIMEOUT`].
    async fn serve_with_shutdown(
        config: &AppConfig,
        env: &EnvSource,
        state: RuntimeState,
        shutdown_signal: ou_runtime::ShutdownSignal,
        enterprise: Enterprise,
    ) -> Result<String, String> {
        serve_with_shutdown_inner(config, env, state, shutdown_signal, enterprise)
            .await
            .map_err(ServeFailure::into_message)
    }

    /// [`serve_with_shutdown`] with a caller-chosen bounded drain window.
    ///
    /// Binds the HTTP listener immediately so `/status/live` answers `200 OK` and
    /// `/status/ready` answers `503` while connecting to Valkey/PostgreSQL and
    /// running boot checks (`#14395`). On shutdown, drains HTTP and OTLP gRPC,
    /// then awaits in-flight background worker jobs and flushes the OTLP telemetry
    /// WAL within `GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS` before returning (`#14396`).
    async fn serve_with_shutdown_and_drain(
        config: &AppConfig,
        env: &EnvSource,
        state: RuntimeState,
        shutdown_signal: ShutdownSignal,
        enterprise: Enterprise,
        drain_timeout: Duration,
    ) -> Result<String, String> {
        serve_with_shutdown_and_drain_inner(
            config,
            env,
            state,
            shutdown_signal,
            enterprise,
            drain_timeout,
        )
        .await
        .map_err(ServeFailure::into_message)
    }

    /// Calls itself until `bytes` of the thread's stack are in use since the first call, `from`,
    /// and answers how many are.
    fn uses_stack(bytes: usize, from: Option<usize>) -> usize {
        let own = std::hint::black_box([0_u8; 1024]);
        let here = own.as_ptr().addr();
        let used = from.unwrap_or(here).abs_diff(here);
        if used >= bytes {
            used
        } else {
            uses_stack(bytes, from.or(Some(here))).max(used)
        }
    }

    /// A thread that runs out of its stack ends the process, and this test with it: 5 MiB are more
    /// than twice what the deepest work of the server was seen to use in such a build.
    #[test]
    fn the_servers_threads_have_room_for_all_a_record_brings_about(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const DEEP: usize = 5 * 1024 * 1024;
        let runtime = server_runtime()?;
        let in_a_task = async { tokio::spawn(async { uses_stack(DEEP, None) }).await };
        assert!(runtime.block_on(in_a_task)? >= DEEP);
        let blocking = async { tokio::task::spawn_blocking(|| uses_stack(DEEP, None)).await };
        assert!(runtime.block_on(blocking)? >= DEEP);
        Ok(())
    }

    #[tokio::test]
    async fn cli_check_config_and_migrate_subcommand() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempdir()?;
        let env_path = dir.path().join("config.env");
        std::fs::write(
            &env_path,
            "HOST=rust.local\nDATABASE_HOST=pg\nCLICKHOUSE_HOST=ch\n",
        )?;

        let mut env = EnvSource::new();
        let out = run_cli(
            [
                "oneuptime",
                "--role",
                "api",
                "--port",
                "3100",
                "--env-file",
                env_path.to_str().ok_or("non-utf8 path")?,
                "--check-config",
            ],
            &mut env,
            None,
        )
        .await?;
        let parsed: serde_json::Value = serde_json::from_str(&out)?;
        assert_eq!(parsed["role"], "api");
        assert_eq!(parsed["port"], 3100);
        assert_eq!(parsed["host"], "rust.local");

        // migrate reaches for the databases (migrate.rs's tests run it against real ones).
        let mut mig_env =
            EnvSource::from_pairs([("DATABASE_HOST", "127.0.0.1"), ("DATABASE_PORT", "1")]);
        let mig_out = run_cli(
            ["oneuptime", "migrate", "--dry-run", "--allow-major-skip"],
            &mut mig_env,
            None,
        )
        .await;
        assert!(mig_out.is_err_and(|e| e.starts_with("could not connect to PostgreSQL")));

        // Invalid role fails cleanly
        let mut err_env = EnvSource::new();
        let bad = run_cli(
            ["oneuptime", "--role", "invalid-role", "--check-config"],
            &mut err_env,
            None,
        )
        .await;
        assert!(bad.is_err());

        // Missing env file fails cleanly
        let bad_file = run_cli(
            [
                "oneuptime",
                "--env-file",
                "/nonexistent/config.env",
                "--check-config",
            ],
            &mut err_env,
            None,
        )
        .await;
        assert!(bad_file.is_err());

        // Invalid bind address returns bind error cleanly for both home and api roles
        let mut bind_env = EnvSource::from_pairs([("BIND_HOST", "256.256.256.256")]);
        assert!(run_cli(
            ["oneuptime", "--role", "home", "--port", "3002"],
            &mut bind_env,
            None
        )
        .await
        .is_err());
        assert!(run_cli(
            ["oneuptime", "--role", "api", "--port", "3002"],
            &mut bind_env,
            None
        )
        .await
        .is_err());

        // Invalid CLI flag, missing *_FILE secret, and invalid PORT fail cleanly
        let bad_flag = run_cli(["oneuptime", "--unknown-flag"], &mut err_env, None).await;
        assert!(bad_flag.is_err());
        let mut bad_secret =
            EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", "/nonexistent/secret.txt")]);
        assert!(
            run_cli(["oneuptime", "--check-config"], &mut bad_secret, None)
                .await
                .is_err()
        );
        let mut bad_port = EnvSource::new();
        assert!(run_cli(
            ["oneuptime", "--port", "0", "--check-config"],
            &mut bad_port,
            None
        )
        .await
        .is_err());

        Ok(())
    }

    #[tokio::test]
    async fn generate_runs_before_and_without_the_server_configuration(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A secret the server could not read and a missing env file: generate reads neither.
        let mut env =
            EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", "/nonexistent/secret.txt")]);
        let out = tempdir()?;
        let dir = out.path().to_str().ok_or("non-utf8 path")?;
        let written = run_cli(
            [
                "oneuptime",
                "--env-file",
                "/nonexistent/config.env",
                "generate",
                "ts-sdk",
                "--out",
                dir,
            ],
            &mut env,
            None,
        )
        .await?;
        assert!(written.starts_with("ts-sdk: wrote "), "{written}");
        assert!(out.path().join("src/generated/Index.ts").is_file());

        // What fails is the generator's, in its words.
        let elsewhere = tempdir()?;
        let root = elsewhere.path().to_str().ok_or("non-utf8 path")?;
        let missing = run_cli(
            ["oneuptime", "generate", "mcp", "--repo-root", root],
            &mut env,
            None,
        )
        .await;
        assert!(
            missing.as_ref().is_err_and(|e| e.contains("VERSION")),
            "{missing:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_server_serves_its_own_metrics_on_the_prometheus_port_until_it_stops(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let free = TcpListener::bind("127.0.0.1:0").await?;
        let port = free.local_addr()?.port();
        drop(free);
        let port_setting = port.to_string();
        let env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", port_setting.as_str()),
        ]);
        let mut cfg = AppConfig::from_env(&env, Some(AppRole::Api), None)?;
        cfg.port = 0;
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        let shutdown = ShutdownController::new();
        let gate = state.gate().clone();
        let signal = shutdown.subscribe();
        let task =
            tokio::spawn(async move { serve_with_shutdown(&cfg, &env, state, signal, None).await });

        // Served from the start, while the server boots.
        let mut scraped = String::new();
        for _ in 0..500 {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(("127.0.0.1", port)).await {
                stream
                    .write_all(
                        b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                stream.read_to_string(&mut scraped).await?;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert!(scraped.starts_with("HTTP/1.1 200"), "{scraped}");
        assert!(scraped.contains("oneuptime_up{app=\"api\"} 1"), "{scraped}");

        shutdown.trigger(&gate);
        let stopped = task.await??;
        assert!(stopped.starts_with("stopped 127.0.0.1:"), "{stopped}");
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn runtime_info_endpoint_answers_master_admins_only(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AppConfig::from_env(&EnvSource::new(), Some(AppRole::StatusPage), None)?;
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        state.gate().open();
        let app = build_app_router(&cfg, &EnvSource::new(), state, None).await?;

        // What the server runs is told to master admins only: with no database to sign one in,
        // the app says it is starting, and tells nothing of what it runs.
        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/runtime-info")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = resp.into_body().collect().await?.to_bytes();
        assert!(!String::from_utf8_lossy(&body).contains("status-page"));

        // Home role mounts ou-home router directly
        let home_cfg = AppConfig::from_env(&EnvSource::new(), Some(AppRole::Home), None)?;
        let home_state = RuntimeState::new("home", "OneUptime", "18.7.0", "dev");
        home_state.gate().open();
        let home_app = build_app_router(&home_cfg, &EnvSource::new(), home_state, None).await?;
        let home_resp = home_app
            .oneshot(Request::builder().uri("/robots.txt").body(Body::empty())?)
            .await?;
        assert_eq!(home_resp.status(), StatusCode::OK);

        // Exercise serve_with_shutdown on an ephemeral port
        let live_env = EnvSource::from_pairs([("BIND_HOST", "127.0.0.1")]);
        let mut live_cfg = AppConfig::from_env(&live_env, Some(AppRole::Api), None)?;
        live_cfg.port = 0;
        let live_state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        let shutdown = ShutdownController::new();
        let gate = live_state.gate().clone();
        let signal = shutdown.subscribe();
        let task = tokio::spawn(async move {
            serve_with_shutdown(&live_cfg, &live_env, live_state, signal, None).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        shutdown.trigger(&gate);
        let res = task.await??;
        assert!(res.starts_with("stopped 127.0.0.1:"));
        // Exercise probe role startup and graceful shutdown via --role=probe
        let cp_app = Router::new().route(
            "/probe-ingest/alive",
            axum::routing::post(|| async { Json(json!({ "status": "ok" })) }),
        );
        let cp_listener = TcpListener::bind("127.0.0.1:0").await?;
        let cp_url = format!("http://{}", cp_listener.local_addr()?);
        tokio::spawn(axum::serve(cp_listener, cp_app).into_future());

        let mut probe_env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_url.as_str()),
            ("PROBE_ID", "probe-cli-test"),
            ("PROBE_KEY", "a-strong-random-key-for-cli-test"),
            ("BIND_HOST", "127.0.0.1"),
            ("PROBE_SNMP_TRAP_RECEIVER_ENABLED", "false"),
            ("PROBE_SYSLOG_RECEIVER_ENABLED", "false"),
            ("PROBE_NETFLOW_RECEIVER_ENABLED", "false"),
        ]);
        // Pick an ephemeral free port for probe control server
        let tmp_probe_sock = TcpListener::bind("127.0.0.1:0").await?;
        let probe_port = tmp_probe_sock.local_addr()?.port().to_string();
        drop(tmp_probe_sock);

        let probe_shutdown = Arc::new(ShutdownController::new());
        let probe_shutdown_trigger = Arc::clone(&probe_shutdown);
        let probe_task = tokio::spawn(async move {
            run_cli_with_shutdown(
                ["oneuptime", "--role", "probe", "--port", &probe_port],
                &mut probe_env,
                probe_shutdown,
                None,
            )
            .await
        });
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        let dummy_gate = ou_runtime::StartupGate::new("OneUptime", "done");
        probe_shutdown_trigger.trigger(&dummy_gate);
        let probe_res = probe_task.await??;
        assert!(probe_res.starts_with("stopped probe 127.0.0.1:"));

        // Invalid probe config fails cleanly
        let mut bad_probe_env = EnvSource::new();
        assert!(
            run_cli(["oneuptime", "--role", "probe"], &mut bad_probe_env, None)
                .await
                .is_err()
        );

        Ok(())
    }

    /// What Node's Community image refuses to start as: ONEUPTIME_EDITION=enterprise
    /// without the Enterprise module.
    const NO_MODULE: &str =
        "ONEUPTIME_EDITION=enterprise, but the OneUptime Enterprise module was not found";

    /// An Enterprise build's module, as ee/Rust hands one in.
    #[derive(Debug)]
    struct Module;

    impl EnterpriseModule for Module {
        fn name(&self) -> &str {
            "test-enterprise"
        }

        fn version(&self) -> &str {
            "0.0.0"
        }
    }

    #[tokio::test]
    async fn the_enterprise_module_reaches_the_server() -> Result<(), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs([("ONEUPTIME_EDITION", "enterprise")]);
        let cfg = AppConfig::from_env(&env, Some(AppRole::StatusPage), None)?;
        let state = || RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        let refused = build_app_router(&cfg, &env, state(), None).await;
        assert!(
            refused.as_ref().is_err_and(|e| e.starts_with(NO_MODULE)),
            "{refused:?}"
        );
        let composed = build_app_router(&cfg, &env, state(), Some(Arc::new(Module))).await;
        assert!(composed.is_ok(), "{:?}", composed.err());

        // From the command line down: with the module the server composes
        // the Enterprise Edition, and only then finds its port taken.
        let taken = TcpListener::bind("127.0.0.1:0").await?;
        let port = taken.local_addr()?.port().to_string();
        let args = [
            "oneuptime",
            "--role",
            "status-page",
            "--port",
            port.as_str(),
        ];
        let pairs = [
            ("ONEUPTIME_EDITION", "enterprise"),
            ("BIND_HOST", "127.0.0.1"),
        ];
        let refused = run_cli(args, &mut EnvSource::from_pairs(pairs), None).await;
        assert!(
            refused.as_ref().is_err_and(|e| e.starts_with(NO_MODULE)),
            "{refused:?}"
        );
        let module: Enterprise = Some(Arc::new(Module));
        let served = run_cli(args, &mut EnvSource::from_pairs(pairs), module).await;
        let bind = format!("failed to bind 127.0.0.1:{port}: ");
        assert!(
            served.as_ref().is_err_and(|e| e.starts_with(&bind)),
            "{served:?}"
        );
        Ok(())
    }

    #[test]
    fn otlp_grpc_bind_addr_honors_role_ingress_flag_and_port_settings(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Non-telemetry role never binds OTLP gRPC even if port is configured.
        let api_env = EnvSource::from_pairs([("OTLP_GRPC_PORT", "4317")]);
        let api_cfg = AppConfig::from_env(&api_env, Some(AppRole::Api), None)?;
        assert_eq!(otlp_grpc_bind_addr(&api_cfg, &api_env)?, None);

        // Default (unset or blank) binds port 4317 on BIND_HOST for Telemetry roles (#14435),
        // and ignores ONEUPTIME_OTLP_GRPC_PORT (the ingress host port setting).
        for env in [
            EnvSource::from_pairs([("BIND_HOST", "127.0.0.1")]),
            EnvSource::from_pairs([("BIND_HOST", "127.0.0.1"), ("OTLP_GRPC_PORT", "")]),
            EnvSource::from_pairs([
                ("BIND_HOST", "127.0.0.1"),
                ("ONEUPTIME_OTLP_GRPC_PORT", "127.0.0.1:9999"),
            ]),
        ] {
            let cfg = AppConfig::from_env(&env, Some(AppRole::Ingest), None)?;
            assert_eq!(
                otlp_grpc_bind_addr(&cfg, &env)?,
                Some("127.0.0.1:4317".parse()?)
            );
        }

        // Explicit off / false disables OTLP gRPC.
        for val in ["off", "OFF", "false", "FALSE"] {
            let env = EnvSource::from_pairs([("OTLP_GRPC_PORT", val)]);
            let cfg = AppConfig::from_env(&env, Some(AppRole::Ingest), None)?;
            assert_eq!(otlp_grpc_bind_addr(&cfg, &env)?, None);
        }

        // RECEIVES_INGRESS_TRAFFIC=false disables OTLP gRPC listener.
        let no_ingress = EnvSource::from_pairs([
            ("RECEIVES_INGRESS_TRAFFIC", "false"),
            ("OTLP_GRPC_PORT", "4317"),
        ]);
        let no_ingress_cfg = AppConfig::from_env(&no_ingress, Some(AppRole::Ingest), None)?;
        assert_eq!(otlp_grpc_bind_addr(&no_ingress_cfg, &no_ingress)?, None);

        // Numeric port combines with BIND_HOST.
        let port_env =
            EnvSource::from_pairs([("BIND_HOST", "127.0.0.1"), ("OTLP_GRPC_PORT", "4319")]);
        let port_cfg = AppConfig::from_env(&port_env, Some(AppRole::Ingest), None)?;
        assert_eq!(
            otlp_grpc_bind_addr(&port_cfg, &port_env)?,
            Some("127.0.0.1:4319".parse()?)
        );

        // Explicit SocketAddr in OTLP_GRPC_PORT binds directly.
        let override_env = EnvSource::from_pairs([("OTLP_GRPC_PORT", "127.0.0.1:0")]);
        let override_cfg = AppConfig::from_env(&override_env, Some(AppRole::Ingest), None)?;
        assert_eq!(
            otlp_grpc_bind_addr(&override_cfg, &override_env)?,
            Some("127.0.0.1:0".parse()?)
        );

        // Invalid value fails cleanly.
        let bad_env = EnvSource::from_pairs([("OTLP_GRPC_PORT", "not-a-port")]);
        let bad_cfg = AppConfig::from_env(&bad_env, Some(AppRole::Ingest), None)?;
        assert!(otlp_grpc_bind_addr(&bad_cfg, &bad_env).is_err());

        Ok(())
    }

    #[test]
    fn mqtt_tcp_config_honors_role_ingress_and_env() -> Result<(), Box<dyn std::error::Error>> {
        // Roles without Telemetry never bind MQTT TCP.
        let env = EnvSource::new();
        let api_cfg = AppConfig::from_env(&env, Some(AppRole::Api), None)?;
        assert!(mqtt_tcp_config(&api_cfg, &env).is_none());

        // Telemetry role enables MQTT TCP on port 1883 by default.
        let ingest_cfg = AppConfig::from_env(&env, Some(AppRole::Ingest), None)?;
        let default_mqtt = mqtt_tcp_config(&ingest_cfg, &env).ok_or("expected mqtt config")?;
        assert!(default_mqtt.enabled);
        assert_eq!(default_mqtt.bind_host, ingest_cfg.bind_host);
        assert_eq!(default_mqtt.port, 1883);

        // RECEIVES_INGRESS_TRAFFIC=false and MQTT_INGEST_ENABLED=false both disable it.
        let no_ingress = EnvSource::from_pairs([("RECEIVES_INGRESS_TRAFFIC", "false")]);
        let no_ingress_cfg = AppConfig::from_env(&no_ingress, Some(AppRole::Ingest), None)?;
        assert!(mqtt_tcp_config(&no_ingress_cfg, &no_ingress).is_none());

        let disabled = EnvSource::from_pairs([("MQTT_INGEST_ENABLED", "false")]);
        let disabled_cfg = AppConfig::from_env(&disabled, Some(AppRole::Ingest), None)?;
        assert!(mqtt_tcp_config(&disabled_cfg, &disabled).is_none());

        // Custom bind host and MQTT_INGEST_PORT are respected.
        let custom = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("MQTT_INGEST_PORT", "2883"),
            ("MQTT_MAX_CONNECTIONS", "512"),
        ]);
        let custom_cfg = AppConfig::from_env(&custom, Some(AppRole::All), None)?;
        let custom_mqtt = mqtt_tcp_config(&custom_cfg, &custom).ok_or("expected custom mqtt")?;
        assert_eq!(custom_mqtt.bind_host, "127.0.0.1");
        assert_eq!(custom_mqtt.port, 2883);
        assert_eq!(custom_mqtt.max_connections, 512);
        Ok(())
    }

    #[test]
    fn a_process_that_runs_the_workers_and_not_the_migrations_runs_the_startup_migrations(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let runs = |role: AppRole, migrates: &str| -> Result<bool, Box<dyn std::error::Error>> {
            let env = EnvSource::from_pairs([("RUN_DATABASE_MIGRATIONS_ON_BOOT", migrates)]);
            let config = AppConfig::from_env(&env, Some(role), None)?;
            Ok(runs_startup_migrations_at_boot(&config))
        };
        // The chart's app and worker pods, and the scale overlay's workers.
        for role in [AppRole::All, AppRole::Worker, AppRole::CriticalWorker] {
            assert!(runs(role, "false")?, "{role:?}");
            // The migrations' own run runs them.
            assert!(!runs(role, "true")?, "{role:?}");
        }
        // Node's ran them where the workers run only.
        for role in [
            AppRole::Api,
            AppRole::Ingest,
            AppRole::TelemetryWriter,
            AppRole::StatusPage,
        ] {
            assert!(!runs(role, "false")?, "{role:?}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn serve_with_shutdown_starts_and_drains_otlp_grpc_listener_when_configured(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        // The database `oneuptime migrate` leaves, which this pod (it does not migrate) starts
        // against: a test database holds what this release's own migrations make but not their
        // records, and the pod would wait for them before it listens.
        ou_db_pg::run_release_migrations(&pool).await?;
        let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
            return Ok(());
        };
        let Some(ch_url) = ou_testkit::service_url("OU_TEST_CLICKHOUSE_URL")? else {
            return Ok(());
        };
        let pg_parsed = url::Url::parse(_db.url())?;
        let vk_parsed = url::Url::parse(&valkey_url)?;
        let ch_parsed = url::Url::parse(&ch_url)?;
        let wal_dir = tempdir()?;
        let free_grpc = TcpListener::bind("127.0.0.1:0").await?;
        let grpc_addr = free_grpc.local_addr()?;
        drop(free_grpc);
        let free_mqtt = TcpListener::bind("127.0.0.1:0").await?;
        let mqtt_addr = free_mqtt.local_addr()?;
        drop(free_mqtt);

        let mut pairs = vec![
            ("BIND_HOST".to_string(), "127.0.0.1".to_string()),
            (
                "RUN_DATABASE_MIGRATIONS_ON_BOOT".to_string(),
                "false".to_string(),
            ),
            ("BLOB_STORE_BACKEND".to_string(), "memory".to_string()),
            (
                "TELEMETRY_WAL_DIR".to_string(),
                wal_dir.path().display().to_string(),
            ),
            ("OTLP_GRPC_PORT".to_string(), grpc_addr.to_string()),
            ("MQTT_INGEST_PORT".to_string(), mqtt_addr.port().to_string()),
            (
                "DATABASE_HOST".to_string(),
                pg_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "DATABASE_PORT".to_string(),
                pg_parsed.port().unwrap_or(5432).to_string(),
            ),
            (
                "DATABASE_USERNAME".to_string(),
                pg_parsed.username().to_string(),
            ),
            (
                "DATABASE_PASSWORD".to_string(),
                pg_parsed.password().unwrap_or("").to_string(),
            ),
            (
                "DATABASE_NAME".to_string(),
                pg_parsed.path().trim_start_matches('/').to_string(),
            ),
            (
                "VALKEY_HOST".to_string(),
                vk_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "VALKEY_PORT".to_string(),
                vk_parsed.port().unwrap_or(6379).to_string(),
            ),
            (
                "CLICKHOUSE_HOST".to_string(),
                ch_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "CLICKHOUSE_PORT".to_string(),
                ch_parsed
                    .port_or_known_default()
                    .unwrap_or(8123)
                    .to_string(),
            ),
            ("CLICKHOUSE_DATABASE".to_string(), "default".to_string()),
            (
                "CLICKHOUSE_USER".to_string(),
                ch_parsed.username().to_string(),
            ),
            (
                "CLICKHOUSE_PASSWORD".to_string(),
                ch_parsed.password().unwrap_or("").to_string(),
            ),
        ];
        let vk_db = vk_parsed.path().trim_start_matches('/');
        if !vk_db.is_empty() {
            pairs.push(("VALKEY_DB".to_string(), vk_db.to_string()));
        }
        let env = EnvSource::from_pairs(pairs);
        let mut cfg = AppConfig::from_env(&env, Some(AppRole::Ingest), None)?;
        cfg.port = 0;
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        let shutdown = ShutdownController::new();
        let gate = state.gate().clone();
        let signal = shutdown.subscribe();
        let task =
            tokio::spawn(async move { serve_with_shutdown(&cfg, &env, state, signal, None).await });

        // Wait until both the native OTLP/gRPC listener and MQTT TCP listener bind and accept TCP connections.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if tokio::net::TcpStream::connect(grpc_addr).await.is_ok()
                && tokio::net::TcpStream::connect(mqtt_addr).await.is_ok()
            {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for OTLP gRPC ({grpc_addr}) and MQTT TCP ({mqtt_addr}) listeners"
            );
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        shutdown.trigger(&gate);
        let res = task.await??;
        assert!(res.starts_with("stopped 127.0.0.1:"), "{res}");
        Ok(())
    }

    #[tokio::test]
    async fn stateless_docs_and_reference_serve_without_datastores(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let docs_dir = root.path().join("app/FeatureSet/Docs");
        std::fs::create_dir_all(docs_dir.join("Content/en/introduction"))?;
        std::fs::create_dir_all(docs_dir.join("Locales"))?;
        std::fs::create_dir_all(docs_dir.join("Static"))?;
        std::fs::write(
            docs_dir.join("nav.json"),
            r#"[{"section":"Get Started","title":"Introduction","links":[{"title":"Getting Started","url":"/docs/introduction/getting-started","isGuide":false}]}]"#,
        )?;
        std::fs::write(
            docs_dir.join("Content/en/introduction/getting-started.md"),
            "# Getting Started\n\nHello from stateless docs.\n",
        )?;

        let env = EnvSource::from_pairs([
            ("HOST", "oneuptime.com"),
            ("HTTP_PROTOCOL", "https"),
            ("ENABLED_FEATURES", "docs,api-reference,install"),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            (
                "ONEUPTIME_FILES_ROOT",
                root.path().to_str().ok_or("non-utf8 path")?,
            ),
        ]);
        let cfg = AppConfig::from_env(&env, None, None)?;
        assert!(is_stateless_docs_only(&cfg));
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        state.gate().open();
        let app = build_app_router(&cfg, &env, state, None).await?;

        let ref_resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/reference/en/introduction")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(ref_resp.status(), StatusCode::OK);

        let docs_resp = app
            .oneshot(
                Request::builder()
                    .uri("/docs/en/introduction/getting-started")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(docs_resp.status(), StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn bounded_drain_stops_despite_half_sent_http_request(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let router = Router::new()
            .route("/status", get(|| async { (StatusCode::OK, "ok") }))
            .route(
                "/slow",
                get(|| async {
                    tokio::time::sleep(Duration::from_millis(80)).await;
                    (StatusCode::OK, "finished")
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let shutdown = Arc::new(ShutdownController::new());
        let gate = StartupGate::new("OneUptime", "running");
        gate.open();

        let drain_timeout = Duration::from_millis(250);
        let signal = shutdown.subscribe();
        let server = tokio::spawn(async move {
            serve_router_with_bounded_drain(listener, router, signal, drain_timeout).await;
        });

        // 1. Half-sent request: opens TCP socket, writes partial headers without final CRLF,
        // and keeps the socket open forever (would hang unbounded axum::serve).
        let mut half_sent = tokio::net::TcpStream::connect(addr).await?;
        half_sent
            .write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\n")
            .await?;
        half_sent.flush().await?;

        // 2. Normal in-flight request that completes within the drain window.
        let mut in_flight = tokio::net::TcpStream::connect(addr).await?;
        in_flight
            .write_all(b"GET /slow HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await?;
        in_flight.flush().await?;

        // Give the server a moment to accept both connections before triggering shutdown.
        tokio::time::sleep(Duration::from_millis(30)).await;
        let started_shutdown = tokio::time::Instant::now();
        shutdown.trigger(&gate);

        // The in-flight request still receives its full HTTP 200 answer during drain.
        let mut response_buf = Vec::new();
        in_flight.read_to_end(&mut response_buf).await?;
        let response_text = String::from_utf8_lossy(&response_buf);
        assert!(
            response_text.contains("200 OK") && response_text.contains("finished"),
            "in-flight request should finish gracefully during drain: {response_text}"
        );

        // Despite `half_sent` staying open, the server must stop within the bounded drain window.
        tokio::time::timeout(Duration::from_secs(2), server).await??;
        let elapsed = started_shutdown.elapsed();
        assert!(
            elapsed >= Duration::from_millis(200) && elapsed < Duration::from_secs(2),
            "expected shutdown to wait roughly the 250ms drain timeout, elapsed={elapsed:?}"
        );

        drop(half_sent);
        Ok(())
    }

    /// A request whose client sent it whole and hung up at once is worked on to its end, and a
    /// server that stops meanwhile waits for it (#16913).
    #[tokio::test]
    async fn a_request_outlives_the_client_that_hung_up_and_the_server_waits_for_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (written, mut writes) = watch::channel(0_usize);
        let go_on = Arc::new(tokio::sync::Notify::new());
        let gone_on = Arc::clone(&go_on);
        let heartbeat = move |body: String| async move {
            written.send_modify(|bytes| *bytes += body.len());
            gone_on.notified().await;
            written.send_modify(|bytes| *bytes *= 10);
        };
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
        state.gate().open();
        let routes = Router::new().route("/heartbeat", axum::routing::post(heartbeat));
        let router = ou_runtime::build_runtime_router(state.clone(), routes);
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let shutdown = Arc::new(ShutdownController::new());
        let signal = shutdown.subscribe();
        let server = tokio::spawn(async move {
            serve_router_with_bounded_drain(listener, router, signal, Duration::from_secs(30))
                .await;
        });

        let mut client = tokio::net::TcpStream::connect(addr).await?;
        client
            .write_all(
                b"POST /heartbeat HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Length: 7\r\n\r\nstillup",
            )
            .await?;
        drop(client);
        let within = Duration::from_secs(10);
        tokio::time::timeout(within, writes.wait_for(|bytes| *bytes == 7)).await??;

        shutdown.trigger(state.gate());
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!server.is_finished(), "the server did not wait");
        go_on.notify_one();
        tokio::time::timeout(within, server).await??;
        assert_eq!(*writes.borrow(), 70);
        Ok(())
    }

    /// A client that never finishes a request's head is cut off once the header read timeout
    /// passes (Node's `headersTimeout`), while a response that streams for longer than that
    /// stays open to its end, as a live stream does.
    #[tokio::test]
    async fn a_request_head_that_never_ends_is_cut_off_and_a_live_stream_is_not(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let router = Router::new()
            .route("/status", get(|| async { (StatusCode::OK, "ok") }))
            .route(
                "/stream",
                get(|| async {
                    let ticks = futures::stream::unfold(0_u8, |tick| async move {
                        if tick == 4 {
                            return None;
                        }
                        tokio::time::sleep(Duration::from_millis(250)).await;
                        let line = axum::body::Bytes::from(format!("tick {tick}\n"));
                        Some((Ok::<_, std::convert::Infallible>(line), tick + 1))
                    });
                    Body::from_stream(ticks)
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let shutdown = Arc::new(ShutdownController::new());
        let gate = StartupGate::new("OneUptime", "running");
        gate.open();
        let signal = shutdown.subscribe();
        let server = tokio::spawn(async move {
            serve_router_with_timeouts(
                listener,
                router,
                signal,
                Duration::from_millis(250),
                Duration::from_millis(300),
            )
            .await;
        });

        let mut half_sent = tokio::net::TcpStream::connect(addr).await?;
        half_sent
            .write_all(b"GET /status HTTP/1.1\r\nHost: 127.0.0.1\r\n")
            .await?;
        half_sent.flush().await?;
        let mut streamed = tokio::net::TcpStream::connect(addr).await?;
        streamed
            .write_all(b"GET /stream HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await?;
        streamed.flush().await?;
        let started = tokio::time::Instant::now();

        // The head that never ends: the server closes the connection, and never answers it.
        let mut cut_off = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), half_sent.read_to_end(&mut cut_off))
            .await
            .map_err(|_| "a request head that never ended kept its connection open")??;
        let cut_off = String::from_utf8_lossy(&cut_off);
        assert!(!cut_off.contains("200 OK"), "{cut_off}");
        assert!(started.elapsed() < Duration::from_secs(3));

        // The stream: every tick, a second after it began, three header timeouts later.
        let mut ticks = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), streamed.read_to_end(&mut ticks))
            .await
            .map_err(|_| "the stream never ended")??;
        let ticks = String::from_utf8_lossy(&ticks);
        assert!(ticks.contains("200 OK"), "{ticks}");
        assert!(
            ticks.contains("tick 0") && ticks.contains("tick 3"),
            "{ticks}"
        );
        assert!(started.elapsed() >= Duration::from_millis(900));

        shutdown.trigger(&gate);
        tokio::time::timeout(Duration::from_secs(2), server).await??;
        Ok(())
    }

    #[tokio::test]
    async fn serve_with_shutdown_and_drain_cuts_half_sent_request_and_marks_gate_shutting_down(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let root = tempdir()?;
        let docs_dir = root.path().join("app/FeatureSet/Docs");
        std::fs::create_dir_all(docs_dir.join("Content/en/introduction"))?;
        std::fs::create_dir_all(docs_dir.join("Locales"))?;
        std::fs::create_dir_all(docs_dir.join("Static"))?;
        std::fs::write(
            docs_dir.join("nav.json"),
            r#"[{"section":"Get Started","title":"Introduction","links":[{"title":"Getting Started","url":"/docs/introduction/getting-started","isGuide":false}]}]"#,
        )?;
        std::fs::write(
            docs_dir.join("Content/en/introduction/getting-started.md"),
            "# Getting Started\n\nHello.\n",
        )?;

        let probe_listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = probe_listener.local_addr()?.port();
        drop(probe_listener);

        let env = EnvSource::from_pairs([
            ("HOST", "oneuptime.com"),
            ("HTTP_PROTOCOL", "https"),
            ("ENABLED_FEATURES", "docs,api-reference,install"),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("BIND_HOST", "127.0.0.1"),
            (
                "ONEUPTIME_FILES_ROOT",
                root.path().to_str().ok_or("non-utf8 path")?,
            ),
        ]);
        let cfg = AppConfig::from_env(&env, None, Some(port))?;
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        let gate = state.gate().clone();
        let shutdown = Arc::new(ShutdownController::new());
        let signal = shutdown.subscribe();

        let task = tokio::spawn(async move {
            serve_with_shutdown_and_drain(
                &cfg,
                &env,
                state,
                signal,
                None,
                Duration::from_millis(200),
            )
            .await
        });

        let addr = format!("127.0.0.1:{port}");
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let mut half_sent = loop {
            if let Ok(stream) = tokio::net::TcpStream::connect(&addr).await {
                break stream;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "server did not bind on {addr}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        half_sent
            .write_all(b"GET /status/ready HTTP/1.1\r\nHost: 127.0.0.1\r\n")
            .await?;
        half_sent.flush().await?;
        tokio::time::sleep(Duration::from_millis(30)).await;

        // Trigger shutdown via controller (as OS SIGTERM/SIGINT does) and confirm bounded stop.
        let dummy_gate = StartupGate::new("OneUptime", "shutdown");
        shutdown.trigger(&dummy_gate);
        let res = tokio::time::timeout(Duration::from_secs(2), task).await???;
        assert!(res.starts_with("stopped 127.0.0.1:"), "{res}");
        assert_eq!(gate.state(), ou_runtime::GateState::ShuttingDown);
        drop(half_sent);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_npm_run_migrate_routes_to_migrate_subcommand(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (rewritten, changed) = normalize_legacy_npm_migrate_args(vec![
            "oneuptime".into(),
            "npm".into(),
            "run".into(),
            "migrate".into(),
        ]);
        assert!(changed);
        assert_eq!(
            rewritten,
            vec![OsString::from("oneuptime"), OsString::from("migrate")]
        );

        let (with_flags, changed_flags) = normalize_legacy_npm_migrate_args(vec![
            "oneuptime".into(),
            "npm".into(),
            "run".into(),
            "migrate".into(),
            "--".into(),
            "--dry-run".into(),
            "--allow-major-skip".into(),
        ]);
        assert!(changed_flags);
        assert_eq!(
            with_flags,
            vec![
                OsString::from("oneuptime"),
                OsString::from("migrate"),
                OsString::from("--dry-run"),
                OsString::from("--allow-major-skip"),
            ]
        );

        let (other, changed_other) = normalize_legacy_npm_migrate_args(vec![
            "oneuptime".into(),
            "npm".into(),
            "run".into(),
            "start".into(),
        ]);
        assert!(!changed_other);
        assert_eq!(other.len(), 4);

        // End-to-end CLI dispatch reaches PostgreSQL migrate instead of clap error.
        let mut mig_env =
            EnvSource::from_pairs([("DATABASE_HOST", "127.0.0.1"), ("DATABASE_PORT", "1")]);
        let res = run_cli(["oneuptime", "npm", "run", "migrate"], &mut mig_env, None).await;
        assert!(
            res.is_err_and(|e| e.starts_with("could not connect to PostgreSQL")),
            "expected legacy npm run migrate to invoke migrate subcommand"
        );
        Ok(())
    }

    /// What `/status/ready` at `addr` answers once it says `said`, which must be soon.
    async fn ready_once_it_says(
        addr: &str,
        said: &str,
        limit: Duration,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let deadline = tokio::time::Instant::now() + limit;
        let mut text = String::new();
        while tokio::time::Instant::now() < deadline {
            if let Ok(mut stream) = tokio::net::TcpStream::connect(addr).await {
                stream
                    .write_all(
                        b"GET /status/ready HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                let mut answered = Vec::new();
                stream.read_to_end(&mut answered).await?;
                text = String::from_utf8_lossy(&answered).into_owned();
                if text.contains(said) {
                    return Ok(text);
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(format!("/status/ready never said {said:?}: {text}").into())
    }

    /// A server that starts while Valkey is away answers at once, gives Valkey a few seconds,
    /// and then waits for PostgreSQL alone (#17777).
    #[tokio::test]
    async fn a_server_that_starts_goes_on_without_a_valkey_that_is_away(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = [
            TcpListener::bind("127.0.0.1:0").await?,
            TcpListener::bind("127.0.0.1:0").await?,
            TcpListener::bind("127.0.0.1:0").await?,
        ];
        let [valkey, postgres, http] = [
            closed[0].local_addr()?.port(),
            closed[1].local_addr()?.port(),
            closed[2].local_addr()?.port(),
        ];
        drop(closed);

        let env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1".to_string()),
            ("VALKEY_HOST", "127.0.0.1".to_string()),
            ("VALKEY_PORT", valkey.to_string()),
            ("DATABASE_HOST", "127.0.0.1".to_string()),
            ("DATABASE_PORT", postgres.to_string()),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false".to_string()),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
        ]);
        let cfg = AppConfig::from_env(&env, Some(AppRole::Api), Some(http))?;
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let gate = state.gate().clone();
        let shutdown = Arc::new(ShutdownController::new());
        let signal = shutdown.subscribe();

        let server = tokio::spawn(async move {
            serve_with_shutdown_and_drain(
                &cfg,
                &env,
                state,
                signal,
                None,
                Duration::from_millis(200),
            )
            .await
        });

        // The HTTP port is open while Valkey is asked, and says so.
        let addr = format!("127.0.0.1:{http}");
        let asked = r#""waitingFor":"Valkey""#;
        let ready_text = ready_once_it_says(&addr, asked, Duration::from_secs(4)).await?;
        assert!(
            ready_text.contains("503 Service Unavailable"),
            "{ready_text}"
        );
        let mut live_stream = tokio::net::TcpStream::connect(&addr).await?;
        live_stream
            .write_all(b"GET /status/live HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await?;
        let mut live_buf = Vec::new();
        live_stream.read_to_end(&mut live_buf).await?;
        let live_text = String::from_utf8_lossy(&live_buf);
        assert!(live_text.contains("200 OK"), "{live_text}");

        let waits_for = "The server is starting: PostgreSQL";
        let ready_text = ready_once_it_says(&addr, waits_for, Duration::from_secs(20)).await?;
        assert!(!ready_text.contains("Valkey"), "{ready_text}");

        shutdown.trigger(&gate);
        let stopped = tokio::time::timeout(Duration::from_secs(5), server).await???;
        assert!(stopped.starts_with("stopped 127.0.0.1:"), "{stopped}");
        Ok(())
    }

    /// A server whose PostgreSQL does not answer waits for it, and says which
    /// one and why on `/status/ready`. Where it is, the wait line in the log says.
    #[tokio::test]
    async fn a_server_waits_for_postgresql_and_says_why_on_status_ready(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let closed = TcpListener::bind("127.0.0.1:0").await?;
        let closed_postgres_port = closed.local_addr()?.port().to_string();
        drop(closed);
        let free = TcpListener::bind("127.0.0.1:0").await?;
        let http_port = free.local_addr()?.port();
        drop(free);

        let env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", closed_postgres_port.as_str()),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("BLOB_STORE_BACKEND", "memory"),
        ]);
        let cfg = AppConfig::from_env(&env, Some(AppRole::Api), Some(http_port))?;
        let state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let gate = state.gate().clone();
        let shutdown = Arc::new(ShutdownController::new());
        let signal = shutdown.subscribe();
        let server = tokio::spawn(async move {
            serve_with_shutdown_and_drain(
                &cfg,
                &env,
                state,
                signal,
                None,
                Duration::from_millis(200),
            )
            .await
        });

        let addr = format!("127.0.0.1:{http_port}");
        let said = "The server is starting: PostgreSQL: connection refused.";
        let ready_text = ready_once_it_says(&addr, said, Duration::from_secs(10)).await?;
        assert!(
            ready_text.contains("503 Service Unavailable"),
            "{ready_text}"
        );
        assert!(!ready_text.contains("127.0.0.1"), "{ready_text}");

        shutdown.trigger(&gate);
        let stopped = tokio::time::timeout(Duration::from_secs(5), server).await???;
        assert!(stopped.starts_with("stopped 127.0.0.1:"), "{stopped}");
        Ok(())
    }

    #[tokio::test]
    async fn non_migrating_pod_fails_fast_on_encryption_secret_mismatch_and_schema_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        // The database `oneuptime migrate` leaves, which a non-migrating pod starts against: a
        // test database holds what this release's own migrations make but not their records, and
        // a pod waits for those as for any migration not applied yet.
        let recorded = ou_db_pg::run_release_migrations(&pool).await?;
        let own: Vec<String> = ou_db_pg::rust_schema_migrations()
            .into_iter()
            .map(|migration| migration.name)
            .collect();
        assert_eq!(recorded, own);
        let pg_parsed = url::Url::parse(_db.url())?;
        let base_pairs = vec![
            ("BIND_HOST".to_string(), "127.0.0.1".to_string()),
            (
                "RUN_DATABASE_MIGRATIONS_ON_BOOT".to_string(),
                "false".to_string(),
            ),
            ("BLOB_STORE_BACKEND".to_string(), "memory".to_string()),
            (
                "DATABASE_HOST".to_string(),
                pg_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "DATABASE_PORT".to_string(),
                pg_parsed.port().unwrap_or(5432).to_string(),
            ),
            (
                "DATABASE_USERNAME".to_string(),
                pg_parsed.username().to_string(),
            ),
            (
                "DATABASE_PASSWORD".to_string(),
                pg_parsed.password().unwrap_or("").to_string(),
            ),
            (
                "DATABASE_NAME".to_string(),
                pg_parsed.path().trim_start_matches('/').to_string(),
            ),
        ];

        // 1. Record encryption key check with `key-one`, then boot a non-migrating
        //    pod with `key-two`: it must fail fast without waiting for shutdown.
        let mut seed_pairs = base_pairs.clone();
        seed_pairs.push(("ENCRYPTION_SECRET".to_string(), "key-one".to_string()));
        migrate::check_encryption_key_at_boot(&EnvSource::from_pairs(seed_pairs))
            .await
            .map_err(|err| format!("{err:?}"))?;

        let mut bad_key_pairs = base_pairs.clone();
        bad_key_pairs.push(("ENCRYPTION_SECRET".to_string(), "key-two".to_string()));
        let bad_key_env = EnvSource::from_pairs(bad_key_pairs);
        let mut bad_key_cfg = AppConfig::from_env(&bad_key_env, Some(AppRole::Api), None)?;
        bad_key_cfg.port = 0;
        let bad_key_shutdown = ShutdownController::new();
        let bad_key_res = tokio::time::timeout(
            Duration::from_secs(10),
            serve_with_shutdown_and_drain(
                &bad_key_cfg,
                &bad_key_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                bad_key_shutdown.subscribe(),
                None,
                Duration::from_millis(200),
            ),
        )
        .await?;
        assert!(
            bad_key_res.as_ref().is_err_and(
                |e| e.starts_with(ou_setup::key_check::ENCRYPTION_SECRET_MISMATCH_PROBLEM)
            ),
            "expected ENCRYPTION_SECRET mismatch failure, got {bad_key_res:?}"
        );

        // 2. Remove a post-18.7.0 migration row so schema is behind baseline and
        //    boot with a short DATABASE_MIGRATION_WAIT_TIMEOUT_MS: must fail fast.
        sqlx::query(
            "DELETE FROM public.migrations WHERE name = 'AddPostmortemMentionedByUserIds1809352000000'",
        )
        .execute(&pool)
        .await?;
        let mut behind_pairs = base_pairs;
        behind_pairs.push(("ENCRYPTION_SECRET".to_string(), "key-one".to_string()));
        behind_pairs.push((
            "DATABASE_MIGRATION_WAIT_TIMEOUT_MS".to_string(),
            "200".to_string(),
        ));
        let behind_env = EnvSource::from_pairs(behind_pairs);
        let mut behind_cfg = AppConfig::from_env(&behind_env, Some(AppRole::Api), None)?;
        behind_cfg.port = 0;
        let behind_shutdown = ShutdownController::new();
        let behind_res = tokio::time::timeout(
            Duration::from_secs(10),
            serve_with_shutdown_and_drain(
                &behind_cfg,
                &behind_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                behind_shutdown.subscribe(),
                None,
                Duration::from_millis(200),
            ),
        )
        .await?;
        assert!(
            behind_res.as_ref().is_err_and(|e| {
                e.contains("AddPostmortemMentionedByUserIds1809352000000")
                    && e.contains("DATABASE_MIGRATION_WAIT_TIMEOUT_MS")
            }),
            "expected schema wait timeout failure, got {behind_res:?}"
        );
        Ok(())
    }

    /// Without `BIND_HOST`, clients come over IPv4 and over IPv6, and each is told by the
    /// address it comes from.
    #[tokio::test]
    async fn without_a_setting_clients_come_over_ipv4_and_over_ipv6(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let config = AppConfig::from_env(&EnvSource::new(), Some(AppRole::Api), None)?;
        let listener = listen(&config.bind_host, 0).await?;
        let port = listener.local_addr()?.port();
        let router = Router::new().route(
            "/",
            get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move { peer.ip().to_string() }),
        );
        let shutdown = ShutdownController::new();
        let serving = tokio::spawn(serve_http(
            listener,
            router,
            shutdown.subscribe(),
            Duration::from_secs(5),
        ));
        let mut addresses = vec!["127.0.0.1"];
        if std::net::TcpListener::bind("[::1]:0").is_ok() {
            addresses.push("::1");
        } else {
            eprintln!("not asked over IPv6: this host has none");
        }
        for address in addresses {
            let mut client = tokio::net::TcpStream::connect((address, port)).await?;
            let request = b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
            client.write_all(request).await?;
            let mut answer = String::new();
            client.read_to_string(&mut answer).await?;
            assert!(answer.ends_with(&format!("\r\n\r\n{address}")), "{answer}");
        }
        serving.abort();
        Ok(())
    }

    #[tokio::test]
    async fn serve_http_preserves_connect_info_socket_addr(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let router = Router::new()
            .route(
                "/peer",
                get(
                    |ConnectInfo(peer_addr): ConnectInfo<SocketAddr>| async move {
                        (
                            StatusCode::OK,
                            Json(json!({
                                "present": true,
                                "ip": peer_addr.ip().to_string(),
                                "port": peer_addr.port(),
                            })),
                        )
                    },
                ),
            )
            .route(
                "/peer-ext",
                get(|request: Request<Body>| async move {
                    match request.extensions().get::<ConnectInfo<SocketAddr>>() {
                        Some(ConnectInfo(peer_addr)) => (
                            StatusCode::OK,
                            Json(json!({
                                "present": true,
                                "ip": peer_addr.ip().to_string(),
                                "port": peer_addr.port(),
                            })),
                        ),
                        None => (StatusCode::BAD_REQUEST, Json(json!({ "present": false }))),
                    }
                }),
            );
        let gate = StartupGate::new("OneUptime", "test");
        let shutdown = ShutdownController::new();
        let server = tokio::spawn(serve_http(
            listener,
            router,
            shutdown.subscribe(),
            Duration::from_secs(5),
        ));

        for path in ["/peer", "/peer-ext"] {
            let mut stream = tokio::net::TcpStream::connect(addr).await?;
            let client_addr = stream.local_addr()?;
            stream
                .write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await?;
            let mut raw = Vec::new();
            stream.read_to_end(&mut raw).await?;
            let response = String::from_utf8(raw)?;
            assert!(
                response.starts_with("HTTP/1.1 200 OK"),
                "expected 200 OK with ConnectInfo on {path}, got: {response}"
            );
            let (_, body) = response
                .split_once("\r\n\r\n")
                .ok_or("missing HTTP response body separator")?;
            let parsed: serde_json::Value = serde_json::from_str(body)?;
            assert_eq!(parsed["present"], json!(true));
            assert_eq!(parsed["ip"], json!("127.0.0.1"));
            assert_eq!(parsed["port"], json!(client_addr.port()));
        }

        shutdown.trigger(&gate);
        tokio::time::timeout(Duration::from_secs(5), server).await??;
        Ok(())
    }

    /// Asks `server` for its one page on a connection that stays open after the answer, a moment
    /// after the connection is there, as a client far away does.
    async fn answered_and_kept_open(
        server: &str,
    ) -> Result<tokio::net::TcpStream, Box<dyn std::error::Error>> {
        use tokio::io::AsyncReadExt as _;

        let mut stream = tokio::net::TcpStream::connect(server).await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        stream
            .write_all(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n")
            .await?;
        let mut answer = vec![0; 1024];
        let read = stream.read(&mut answer).await?;
        let answer = String::from_utf8_lossy(answer.get(..read).unwrap_or_default()).to_string();
        if answer.starts_with("HTTP/1.1 200 OK") {
            Ok(stream)
        } else {
            Err(format!("not answered: {answer:?}").into())
        }
    }

    /// A server that may open only 64 files, and 100 clients that ask once and keep their
    /// connection, as browsers and proxies do: each is answered, as those that only wait are
    /// closed when there is no room left (#17245). The server is this test run again, as the
    /// limit is the process's own.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_server_with_no_files_left_closes_idle_connections_and_answers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::{AsyncBufReadExt as _, BufReader};

        const SERVES: &str = "OU_TEST_SERVES_WITH_FEW_FILES";
        const TEST: &str = "tests::a_server_with_no_files_left_closes_idle_connections_and_answers";
        if std::env::var_os(SERVES).is_some() {
            let listener = TcpListener::bind("127.0.0.1:0").await?;
            println!("\nserves on {}", listener.local_addr()?);
            let router = Router::new().route("/", get(|| async { "well" }));
            let shutdown = ShutdownController::new();
            let serves = serve_http(
                listener,
                router,
                shutdown.subscribe(),
                Duration::from_secs(120),
            );
            // Until it is ended by the test that started it.
            let _ = tokio::time::timeout(Duration::from_secs(120), serves).await;
            return Ok(());
        }

        let mut server = tokio::process::Command::new("sh")
            .args(["-c", "ulimit -n 64; exec \"$0\" \"$@\""])
            .arg(std::env::current_exe()?)
            .args(["--exact", TEST, "--nocapture"])
            .env(SERVES, "1")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut printed = BufReader::new(server.stdout.take().ok_or("no output")?).lines();
        let address = tokio::time::timeout(Duration::from_secs(60), async {
            while let Some(line) = printed.next_line().await? {
                if let Some(address) = line.strip_prefix("serves on ") {
                    return Ok::<_, std::io::Error>(Some(address.to_string()));
                }
            }
            Ok(None)
        })
        .await??
        .ok_or("the server did not start")?;

        let mut open = Vec::new();
        for client in 0..100 {
            let connection =
                tokio::time::timeout(Duration::from_secs(20), answered_and_kept_open(&address))
                    .await
                    .map_err(|_| format!("client {client} got no answer"))??;
            open.push(connection);
        }
        server.kill().await?;
        Ok(())
    }

    #[tokio::test]
    async fn serve_fails_fast_on_occupied_otlp_grpc_and_mqtt_ports(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Occupied OTLP gRPC port fails startup immediately before opening readiness (#16152).
        let occupied_grpc = TcpListener::bind("127.0.0.1:0").await?;
        let grpc_port = occupied_grpc.local_addr()?.port();
        let grpc_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1".to_string()),
            ("OTLP_GRPC_PORT", grpc_port.to_string()),
            ("MQTT_INGEST_ENABLED", "false".to_string()),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
        ]);
        let mut grpc_cfg = AppConfig::from_env(&grpc_env, Some(AppRole::Ingest), None)?;
        grpc_cfg.port = 0;
        let grpc_state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let grpc_shutdown = ShutdownController::new();
        let grpc_res = tokio::time::timeout(
            Duration::from_secs(5),
            serve_with_shutdown_and_drain_inner(
                &grpc_cfg,
                &grpc_env,
                grpc_state.clone(),
                grpc_shutdown.subscribe(),
                None,
                Duration::from_millis(200),
            ),
        )
        .await?;
        match grpc_res {
            Err(ServeFailure::Unrecorded(err)) => {
                assert!(
                    err.contains("failed to bind OTLP gRPC listener"),
                    "unexpected OTLP bind error: {err}"
                );
            }
            other => {
                return Err(format!("expected Unrecorded OTLP bind error, got {other:?}").into());
            }
        }
        assert_ne!(grpc_state.gate().state(), GateState::Open);
        drop(occupied_grpc);

        // 2. Occupied MQTT TCP port fails startup immediately before opening readiness (#16152).
        let occupied_mqtt = TcpListener::bind("127.0.0.1:0").await?;
        let mqtt_port = occupied_mqtt.local_addr()?.port();
        let mqtt_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1".to_string()),
            ("OTLP_GRPC_PORT", "off".to_string()),
            ("MQTT_INGEST_ENABLED", "true".to_string()),
            ("MQTT_INGEST_PORT", mqtt_port.to_string()),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
        ]);
        let mut mqtt_cfg = AppConfig::from_env(&mqtt_env, Some(AppRole::Ingest), None)?;
        mqtt_cfg.port = 0;
        let mqtt_state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let mqtt_shutdown = ShutdownController::new();
        let mqtt_res = tokio::time::timeout(
            Duration::from_secs(5),
            serve_with_shutdown_and_drain_inner(
                &mqtt_cfg,
                &mqtt_env,
                mqtt_state.clone(),
                mqtt_shutdown.subscribe(),
                None,
                Duration::from_millis(200),
            ),
        )
        .await?;
        match mqtt_res {
            Err(ServeFailure::Unrecorded(err)) => {
                assert!(
                    err.contains("failed to bind MQTT TCP listener"),
                    "unexpected MQTT bind error: {err}"
                );
            }
            other => {
                return Err(format!("expected Unrecorded MQTT bind error, got {other:?}").into());
            }
        }
        assert_ne!(mqtt_state.gate().state(), GateState::Open);
        drop(occupied_mqtt);
        Ok(())
    }

    #[tokio::test]
    async fn recorded_fatal_end_is_not_overwritten_by_run_args(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // When `serve_with_shutdown_and_drain_inner` catches a post-bind fatal error, it records
        // `FatalEnd` once and returns `ServeFailure::Recorded`, preventing `run_args` from
        // overwriting it with a second `FailedToStart` (#16152).
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let _ = ou_db_pg::run_release_migrations(&pool).await?;
        let pg_parsed = url::Url::parse(_db.url())?;
        let db_name = pg_parsed.path().trim_start_matches('/').to_string();
        let env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1".to_string()),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false".to_string()),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
            (
                "DATABASE_HOST",
                pg_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "DATABASE_PORT",
                pg_parsed.port().unwrap_or(5432).to_string(),
            ),
            ("DATABASE_USERNAME", pg_parsed.username().to_string()),
            (
                "DATABASE_PASSWORD",
                pg_parsed.password().unwrap_or("").to_string(),
            ),
            ("DATABASE_NAME", db_name.clone()),
            ("ENCRYPTION_SECRET", "key-one".to_string()),
        ]);
        migrate::check_encryption_key_at_boot(&env)
            .await
            .map_err(|err| format!("{err:?}"))?;

        let bad_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1".to_string()),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false".to_string()),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
            (
                "DATABASE_HOST",
                pg_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "DATABASE_PORT",
                pg_parsed.port().unwrap_or(5432).to_string(),
            ),
            ("DATABASE_USERNAME", pg_parsed.username().to_string()),
            (
                "DATABASE_PASSWORD",
                pg_parsed.password().unwrap_or("").to_string(),
            ),
            ("DATABASE_NAME", db_name),
            ("ENCRYPTION_SECRET", "key-two".to_string()),
        ]);
        let mut cfg = AppConfig::from_env(&bad_env, Some(AppRole::Api), None)?;
        cfg.port = 0;
        let shutdown = ShutdownController::new();
        let res = tokio::time::timeout(
            Duration::from_secs(10),
            serve_with_shutdown_and_drain_inner(
                &cfg,
                &bad_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                shutdown.subscribe(),
                None,
                Duration::from_millis(200),
            ),
        )
        .await?;
        match res {
            Err(ServeFailure::Recorded(msg)) => {
                assert!(
                    msg.starts_with(ou_setup::key_check::ENCRYPTION_SECRET_MISMATCH_PROBLEM),
                    "expected encryption key mismatch failure, got: {msg}"
                );
            }
            other => {
                return Err(format!("expected ServeFailure::Recorded, got {other:?}").into());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn auxiliary_bind_configs_warnings_accept_errors_and_drain_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        // RECEIVES_INGRESS_TRAFFIC=false skips both OTLP gRPC and MQTT TCP listeners
        let no_ingress_env = EnvSource::from_pairs([
            ("RECEIVES_INGRESS_TRAFFIC", "false"),
            ("MQTT_INGEST_ENABLED", "true"),
        ]);
        let ingest_cfg = AppConfig::from_env(&no_ingress_env, Some(AppRole::Ingest), None)?;
        assert_eq!(otlp_grpc_bind_addr(&ingest_cfg, &no_ingress_env)?, None);
        assert!(mqtt_tcp_config(&ingest_cfg, &no_ingress_env).is_none());

        // Invalid BIND_HOST returns error from otlp_grpc_bind_addr
        let mut bad_host_cfg = AppConfig::from_env(&EnvSource::new(), Some(AppRole::Ingest), None)?;
        bad_host_cfg.bind_host = "not-an-ip-address".to_string();
        assert!(otlp_grpc_bind_addr(&bad_host_cfg, &EnvSource::new())
            .is_err_and(|e| e.contains("invalid BIND_HOST")));

        // Invalid GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS & GRPC_MAX_CONCURRENT_STREAMS log warnings
        let warn_env = EnvSource::from_pairs([
            ("GRACEFUL_SHUTDOWN_HANDLER_TIMEOUT_MS", "not-a-number"),
            ("GRPC_MAX_CONCURRENT_STREAMS", "not-a-number"),
        ]);
        let warn_cfg = AppConfig::from_env(&warn_env, Some(AppRole::Api), None)?;
        assert_eq!(
            handler_drain_timeout(&warn_cfg, &warn_env),
            HTTP_DRAIN_TIMEOUT
        );
        assert!(otlp_grpc_max_concurrent_streams(&warn_env) > 0);

        // runs_startup_migrations_at_boot matrix
        let worker_no_mig = AppConfig::from_env(
            &EnvSource::from_pairs([("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false")]),
            Some(AppRole::Worker),
            None,
        )?;
        assert!(runs_startup_migrations_at_boot(&worker_no_mig));
        let worker_with_mig = AppConfig::from_env(
            &EnvSource::from_pairs([("RUN_DATABASE_MIGRATIONS_ON_BOOT", "true")]),
            Some(AppRole::Worker),
            None,
        )?;
        assert!(!runs_startup_migrations_at_boot(&worker_with_mig));

        // startup_migrations_boot_step launches background task cleanly (and logs error on unreachable PG)
        let bad_pg_env = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("DATABASE_CONNECT_TIMEOUT_MS", "50"),
        ]);
        let step = startup_migrations_boot_step(bad_pg_env);
        let boot = ou_app::boot::start(
            vec![step],
            ou_app::BootPolicy {
                first_retry: Duration::from_millis(10),
                longest_retry: Duration::from_millis(20),
            },
            "OneUptime".to_string(),
        );
        tokio::time::timeout(Duration::from_secs(2), async {
            while boot.waiting_for().is_some() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;

        // OneUptime Health's "Run the migrations again" says what is wrong
        let nowhere = EnvSource::from_pairs([
            ("DATABASE_HOST", "127.0.0.1"),
            ("DATABASE_PORT", "1"),
            ("DATABASE_CONNECT_TIMEOUT_MS", "50"),
        ]);
        let runner = migrations_at_start::runner(nowhere, ReleaseTables::default());
        assert!(runner
            .run()
            .await
            .is_err_and(|e| e.contains("could not connect to PostgreSQL")));

        // handle_accept_error: transient returns immediately; non-transient logs & sleeps 1s
        handle_accept_error(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "peer reset",
        ))
        .await;
        handle_accept_error(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "aborted",
        ))
        .await;
        handle_accept_error(std::io::Error::other("too many open files")).await;

        // drain_auxiliary_listener: Err, aborted JoinError, and timeout abort
        let budget = GracefulShutdownBudget::start(Duration::from_secs(5));
        let err_task = tokio::spawn(async { Err::<(), String>("bind failed".to_string()) });
        assert_eq!(
            drain_auxiliary_listener(
                Some(err_task),
                "test listener",
                &budget,
                Duration::from_millis(100)
            )
            .await
            .as_deref(),
            Some("bind failed")
        );
        let aborted_task = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok::<(), String>(())
        });
        aborted_task.abort();
        assert!(drain_auxiliary_listener(
            Some(aborted_task),
            "test listener",
            &budget,
            Duration::from_millis(100),
        )
        .await
        .is_some_and(|m| m.contains("test listener task failed")));

        let slow_task = tokio::spawn(async {
            tokio::time::sleep(Duration::from_secs(10)).await;
            Ok::<(), String>(())
        });
        assert_eq!(
            drain_auxiliary_listener(
                Some(slow_task),
                "slow listener",
                &budget,
                Duration::from_millis(50),
            )
            .await,
            None
        );

        // spawn_otlp_grpc_task & spawn_mqtt_tcp_task when routes sender closes before delivering routes
        let (routes_tx, routes_rx) = watch::channel::<Option<ou_app::Routes>>(None);
        let (fatal_tx, _fatal_rx) = watch::channel::<Option<String>>(None);
        let shutdown = ShutdownController::new();
        let grpc_task = spawn_otlp_grpc_task(
            "127.0.0.1:0".parse()?,
            16,
            routes_rx.clone(),
            &shutdown,
            fatal_tx.clone(),
        );
        let mqtt_cfg = ou_app::ingest::MqttTcpConfig {
            enabled: true,
            bind_host: "127.0.0.1".to_string(),
            port: 0,
            max_connections: 16,
        };
        let mqtt_task = spawn_mqtt_tcp_task(mqtt_cfg, routes_rx, &shutdown, fatal_tx);
        drop(routes_tx);
        assert_eq!(grpc_task.await?, Ok(()));
        assert_eq!(mqtt_task.await?, Ok(()));

        // normalize_legacy_npm_migrate_args with `--` separator
        let (rewritten, was_legacy) = normalize_legacy_npm_migrate_args(vec![
            OsString::from("oneuptime"),
            OsString::from("npm"),
            OsString::from("run"),
            OsString::from("migrate"),
            OsString::from("--"),
            OsString::from("--dry-run"),
        ]);
        assert!(was_legacy);
        assert_eq!(
            rewritten,
            vec![
                OsString::from("oneuptime"),
                OsString::from("migrate"),
                OsString::from("--dry-run"),
            ]
        );

        Ok(())
    }

    #[tokio::test]
    async fn serve_router_with_timeouts_cuts_lingering_connection_and_serves_h2c(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        // 1. Lingering half-sent HTTP/1 request triggers drain_timeout abort warning.
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let shutdown = ShutdownController::new();
        let gate = StartupGate::new("OneUptime", "ready");
        let app = Router::new().route("/ok", get(|| async { "ok" }));
        let server = tokio::spawn(serve_router_with_timeouts(
            listener,
            app,
            shutdown.subscribe(),
            Duration::from_millis(60),
            Duration::from_secs(30),
        ));
        let mut partial = tokio::net::TcpStream::connect(addr).await?;
        partial.write_all(b"GET /ok HTTP/1.1\r\n").await?;
        tokio::time::sleep(Duration::from_millis(20)).await;
        shutdown.trigger(&gate);
        tokio::time::timeout(Duration::from_secs(3), server).await??;
        drop(partial);

        // 2. HTTP/2 prior-knowledge (h2c) request succeeds and drains cleanly.
        let h2_listener = TcpListener::bind("127.0.0.1:0").await?;
        let h2_addr = h2_listener.local_addr()?;
        let h2_shutdown = ShutdownController::new();
        let h2_gate = StartupGate::new("OneUptime", "ready");
        let h2_app =
            Router::new().route(
                "/h2",
                get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
                    format!("h2:{}", peer.ip())
                }),
            );
        let h2_server = tokio::spawn(serve_router_with_timeouts(
            h2_listener,
            h2_app,
            h2_shutdown.subscribe(),
            Duration::from_secs(2),
            Duration::from_secs(10),
        ));
        let h2_stream = tokio::net::TcpStream::connect(h2_addr).await?;
        let (mut sender, conn) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(h2_stream))
                .await?;
        let conn_task = tokio::spawn(async move {
            let _ = conn.await;
        });
        let req = Request::builder()
            .uri(format!("http://{h2_addr}/h2"))
            .body(Body::empty())?;
        let resp = sender.send_request(req).await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await?.to_bytes();
        assert_eq!(&body[..], b"h2:127.0.0.1");
        h2_shutdown.trigger(&h2_gate);
        tokio::time::timeout(Duration::from_secs(3), h2_server).await??;
        conn_task.abort();
        Ok(())
    }

    #[tokio::test]
    async fn home_role_stateless_docs_and_legacy_npm_migrate_run_paths(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        // 1. AppRole::Home through run_cli_with_shutdown with unknown setting warning + clean stop
        let free = std::net::TcpListener::bind("127.0.0.1:0")?;
        let home_port = free.local_addr()?.port().to_string();
        drop(free);
        let mut home_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "off"),
            ("UNKNOWN_AUDIT_COVERAGE_SETTING", "1"),
        ]);
        let shutdown = Arc::new(ShutdownController::new());
        let trigger = Arc::clone(&shutdown);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(150)).await;
            let gate = StartupGate::new("OneUptime", "stop");
            trigger.trigger(&gate);
        });
        let stopped = run_cli_with_shutdown(
            ["oneuptime", "--role", "home", "--port", &home_port],
            &mut home_env,
            shutdown,
            None,
        )
        .await?;
        assert!(stopped.starts_with("stopped 127.0.0.1:"), "{stopped}");

        // 2. build_stateless_docs_server defaults BLOB_STORE_BACKEND and shipped ENCRYPTION_SECRET
        let docs_env = EnvSource::from_pairs([
            ("ENABLED_FEATURES", "docs"),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("ENCRYPTION_SECRET", "secret"),
        ]);
        let mut docs_cfg = AppConfig::from_env(&docs_env, Some(AppRole::Api), None)?;
        docs_cfg.port = 0;
        assert!(is_stateless_docs_only(&docs_cfg));
        let docs_state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let (docs_router, docs_routes) =
            build_stateless_docs_server(&docs_cfg, &docs_env, docs_state, None).await?;
        assert!(docs_routes.is_none());
        let live_resp = docs_router
            .oneshot(Request::builder().uri("/status/live").body(Body::empty())?)
            .await?;
        assert_eq!(live_resp.status(), StatusCode::OK);

        // 3. Legacy `npm run migrate -- --dry-run` routes to migrate subcommand and logs notice
        let mut legacy_env =
            EnvSource::from_pairs([("DATABASE_HOST", "127.0.0.1"), ("DATABASE_PORT", "1")]);
        let legacy_res = run_cli_with_shutdown(
            ["oneuptime", "npm", "run", "migrate", "--", "--dry-run"],
            &mut legacy_env,
            Arc::new(ShutdownController::new()),
            None,
        )
        .await;
        assert!(legacy_res.is_err_and(|e| e.starts_with("could not connect to PostgreSQL")));

        // 4. Invalid BLOB_STORE_BACKEND triggers compose error in stateless docs and serve loop
        let bad_blob_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("BLOB_STORE_BACKEND", "invalid-backend"),
            ("ENABLED_FEATURES", "docs"),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "off"),
        ]);
        let mut bad_docs_cfg = AppConfig::from_env(&bad_blob_env, Some(AppRole::Api), None)?;
        bad_docs_cfg.port = 0;
        let bad_docs = build_stateless_docs_server(
            &bad_docs_cfg,
            &bad_blob_env,
            RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
            None,
        )
        .await;
        assert!(bad_docs.is_err());

        let bad_serve_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("BLOB_STORE_BACKEND", "invalid-backend"),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "off"),
        ]);
        let mut bad_serve_cfg = AppConfig::from_env(&bad_serve_env, Some(AppRole::Api), None)?;
        bad_serve_cfg.port = 0;
        let bad_serve = tokio::time::timeout(
            Duration::from_secs(5),
            serve_with_shutdown_and_drain_inner(
                &bad_serve_cfg,
                &bad_serve_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                ShutdownController::new().subscribe(),
                None,
                Duration::from_millis(100),
            ),
        )
        .await?;
        assert!(matches!(bad_serve, Err(ServeFailure::Recorded(_))));
        Ok(())
    }

    #[tokio::test]
    async fn boot_migration_wait_timeout_cancel_and_boot_migrate_mismatch(
    ) -> Result<(), Box<dyn std::error::Error>> {
        ou_testkit::trace_everything();
        let empty_db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pg_parsed = url::Url::parse(empty_db.url())?;
        let db_name = pg_parsed.path().trim_start_matches('/').to_string();

        // 1. Non-migrating pod on an empty database times out waiting for schema migrations -> fatal_tx
        let timeout_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1".to_string()),
            ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false".to_string()),
            ("DATABASE_MIGRATION_WAIT_TIMEOUT_MS", "50".to_string()),
            ("BLOB_STORE_BACKEND", "memory".to_string()),
            ("OPENTELEMETRY_PROMETHEUS_PORT", "off".to_string()),
            (
                "DATABASE_HOST",
                pg_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "DATABASE_PORT",
                pg_parsed.port().unwrap_or(5432).to_string(),
            ),
            ("DATABASE_USERNAME", pg_parsed.username().to_string()),
            (
                "DATABASE_PASSWORD",
                pg_parsed.password().unwrap_or("").to_string(),
            ),
            ("DATABASE_NAME", db_name.clone()),
        ]);
        let mut timeout_cfg = AppConfig::from_env(&timeout_env, Some(AppRole::Worker), None)?;
        timeout_cfg.port = 0;
        let timeout_res = tokio::time::timeout(
            Duration::from_secs(10),
            serve_with_shutdown_and_drain_inner(
                &timeout_cfg,
                &timeout_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                ShutdownController::new().subscribe(),
                None,
                Duration::from_millis(100),
            ),
        )
        .await?;
        assert!(matches!(timeout_res, Err(ServeFailure::Recorded(_))));

        // 2. Non-migrating pod on empty database cancelled via shutdown while waiting -> clean stop
        let mut cancel_env = timeout_env.clone();
        cancel_env.set("DATABASE_MIGRATION_WAIT_TIMEOUT_MS", "60000");
        let cancel_shutdown = Arc::new(ShutdownController::new());
        let cancel_trigger = Arc::clone(&cancel_shutdown);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            let gate = StartupGate::new("OneUptime", "cancel");
            cancel_trigger.trigger(&gate);
        });
        let cancel_res = tokio::time::timeout(
            Duration::from_secs(10),
            serve_with_shutdown_and_drain_inner(
                &timeout_cfg,
                &cancel_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                cancel_shutdown.subscribe(),
                None,
                Duration::from_millis(100),
            ),
        )
        .await?;
        assert!(
            cancel_res.is_ok(),
            "expected clean cancel, got {cancel_res:?}"
        );

        // 3. Migrating pod with mismatched ENCRYPTION_SECRET triggers fatal_tx via boot migrate step
        let (_mig_db, mig_pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let _ = ou_db_pg::run_release_migrations(&mig_pool).await?;
        mig_pool.close().await;
        let mig_parsed = url::Url::parse(_mig_db.url())?;
        let mig_name = mig_parsed.path().trim_start_matches('/').to_string();
        let seed_env = EnvSource::from_pairs([
            (
                "DATABASE_HOST",
                mig_parsed.host_str().unwrap_or("127.0.0.1").to_string(),
            ),
            (
                "DATABASE_PORT",
                mig_parsed.port().unwrap_or(5432).to_string(),
            ),
            ("DATABASE_USERNAME", mig_parsed.username().to_string()),
            (
                "DATABASE_PASSWORD",
                mig_parsed.password().unwrap_or("").to_string(),
            ),
            ("DATABASE_NAME", mig_name.clone()),
            ("ENCRYPTION_SECRET", "boot-key-one".to_string()),
        ]);
        migrate::check_encryption_key_at_boot(&seed_env)
            .await
            .map_err(|e| format!("{e:?}"))?;

        let mut mismatch_env = seed_env.clone();
        mismatch_env.set("BIND_HOST", "127.0.0.1");
        mismatch_env.set("RUN_DATABASE_MIGRATIONS_ON_BOOT", "true");
        mismatch_env.set("BLOB_STORE_BACKEND", "memory");
        mismatch_env.set("OPENTELEMETRY_PROMETHEUS_PORT", "off");
        mismatch_env.set("ENCRYPTION_SECRET", "boot-key-two");
        if let Ok(ch_url) = std::env::var("OU_TEST_CLICKHOUSE_URL") {
            if let Ok(parsed) = url::Url::parse(&ch_url) {
                mismatch_env.set("CLICKHOUSE_HOST", parsed.host_str().unwrap_or("127.0.0.1"));
                mismatch_env.set("CLICKHOUSE_PORT", parsed.port().unwrap_or(8123).to_string());
                mismatch_env.set("CLICKHOUSE_USER", parsed.username());
                mismatch_env.set("CLICKHOUSE_PASSWORD", parsed.password().unwrap_or(""));
            }
        }
        let mut mismatch_cfg = AppConfig::from_env(&mismatch_env, Some(AppRole::Api), None)?;
        mismatch_cfg.port = 0;
        let mismatch_res = tokio::time::timeout(
            Duration::from_secs(45),
            serve_with_shutdown_and_drain_inner(
                &mismatch_cfg,
                &mismatch_env,
                RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
                ShutdownController::new().subscribe(),
                None,
                Duration::from_millis(100),
            ),
        )
        .await?;
        assert!(
            matches!(
                mismatch_res,
                Err(ServeFailure::Recorded(ref msg))
                    if msg.starts_with(ou_setup::key_check::ENCRYPTION_SECRET_MISMATCH_PROBLEM)
            ),
            "expected encryption mismatch Recorded failure, got {mismatch_res:?}"
        );

        // 4. Migrating pod with matching ENCRYPTION_SECRET completes boot migrate step cleanly,
        // and auxiliary OTLP gRPC / MQTT tasks handle occupied-port bind failures & shutdown cleanly.
        let mut ok_mig_env = mismatch_env.clone();
        ok_mig_env.set("ENCRYPTION_SECRET", "boot-key-one");
        ok_mig_env.set("OTLP_GRPC_PORT", "off");
        ok_mig_env.set("MQTT_INGEST_ENABLED", "false");
        let mut ingest_cfg = AppConfig::from_env(&ok_mig_env, Some(AppRole::Ingest), None)?;
        ingest_cfg.port = 0;
        let ok_state = RuntimeState::new("api", "OneUptime", "18.8.0", "dev");
        let ok_shutdown = ShutdownController::new();
        let (_router, maybe_routes) = build_app_server_with_context(
            &ingest_cfg,
            &ok_mig_env,
            ok_state,
            None,
            DatastoreWait::from_env(&ok_mig_env),
            ok_shutdown.subscribe(),
            None,
        )
        .await?;
        if let Some(routes) = maybe_routes {
            // Wait until routes finish booting so OTLP service & MQTT broker are published
            let mut otlp_rx = routes.subscribe_otlp_service();
            let _ =
                tokio::time::timeout(Duration::from_secs(15), otlp_rx.wait_for(Option::is_some))
                    .await;
            let mut mqtt_rx = routes.subscribe_mqtt_broker();
            let _ = tokio::time::timeout(Duration::from_secs(5), mqtt_rx.wait_for(Option::is_some))
                .await;

            // Occupied OTLP gRPC port inside spawn_otlp_grpc_task triggers fatal_tx & returns Err
            let occ_grpc = TcpListener::bind("127.0.0.1:0").await?;
            let occ_grpc_addr = occ_grpc.local_addr()?;
            let (r_tx, r_rx) = watch::channel(Some(routes.clone()));
            let (f_tx, f_rx) = watch::channel(None);
            let aux_shutdown = ShutdownController::new();
            let grpc_fail =
                spawn_otlp_grpc_task(occ_grpc_addr, 16, r_rx.clone(), &aux_shutdown, f_tx.clone());
            let grpc_out = tokio::time::timeout(Duration::from_secs(5), grpc_fail).await??;
            assert!(grpc_out.is_err());
            assert!(f_rx.borrow().is_some());
            drop(occ_grpc);

            // Occupied MQTT TCP port inside spawn_mqtt_tcp_task triggers fatal_tx & returns Err
            let occ_mqtt = TcpListener::bind("127.0.0.1:0").await?;
            let occ_mqtt_port = occ_mqtt.local_addr()?.port();
            let (mf_tx, mf_rx) = watch::channel(None);
            let mqtt_fail = spawn_mqtt_tcp_task(
                ou_app::ingest::MqttTcpConfig {
                    enabled: true,
                    bind_host: "127.0.0.1".to_string(),
                    port: occ_mqtt_port,
                    max_connections: 16,
                },
                r_rx.clone(),
                &aux_shutdown,
                mf_tx,
            );
            let mqtt_out = tokio::time::timeout(Duration::from_secs(5), mqtt_fail).await??;
            assert!(mqtt_out.is_err());
            assert!(mf_rx.borrow().is_some());
            drop(occ_mqtt);

            // Disabled MQTT config inside spawn_mqtt_tcp_task returns Ok(()) via None handle
            let (df_tx, _df_rx) = watch::channel(None);
            let mqtt_disabled = spawn_mqtt_tcp_task(
                ou_app::ingest::MqttTcpConfig {
                    enabled: false,
                    bind_host: "127.0.0.1".to_string(),
                    port: 0,
                    max_connections: 16,
                },
                r_rx,
                &aux_shutdown,
                df_tx,
            );
            let disabled_out =
                tokio::time::timeout(Duration::from_secs(5), mqtt_disabled).await??;
            assert_eq!(disabled_out, Ok(()));

            drop(r_tx);
            let _ = routes.drain_background_tasks(Duration::from_secs(2)).await;
        }
        drop(_router);

        // 5. StatusPage routes (no OTLP service / MQTT broker) exercise shutdown while waiting
        // on subscribe_otlp_service / subscribe_mqtt_broker.
        let mut sp_env = seed_env.clone();
        sp_env.set("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false");
        sp_env.set("BLOB_STORE_BACKEND", "memory");
        sp_env.set("OPENTELEMETRY_PROMETHEUS_PORT", "off");
        let mut sp_cfg = AppConfig::from_env(&sp_env, Some(AppRole::StatusPage), None)?;
        sp_cfg.port = 0;
        let sp_shutdown = ShutdownController::new();
        let (_sp_router, sp_maybe_routes) = build_app_server_with_context(
            &sp_cfg,
            &sp_env,
            RuntimeState::new("api", "OneUptime", "18.8.0", "dev"),
            None,
            DatastoreWait::from_env(&sp_env),
            sp_shutdown.subscribe(),
            None,
        )
        .await?;
        if let Some(sp_routes) = sp_maybe_routes {
            let (sr_tx, sr_rx) = watch::channel(Some(sp_routes.clone()));
            let (sf_tx, _sf_rx) = watch::channel(None);
            let wait_shutdown = ShutdownController::new();
            let g_task = spawn_otlp_grpc_task(
                "127.0.0.1:0".parse()?,
                16,
                sr_rx.clone(),
                &wait_shutdown,
                sf_tx.clone(),
            );
            let m_task = spawn_mqtt_tcp_task(
                ou_app::ingest::MqttTcpConfig {
                    enabled: true,
                    bind_host: "127.0.0.1".to_string(),
                    port: 0,
                    max_connections: 16,
                },
                sr_rx,
                &wait_shutdown,
                sf_tx,
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
            let gate = StartupGate::new("OneUptime", "stop");
            wait_shutdown.trigger(&gate);
            assert_eq!(g_task.await?, Ok(()));
            assert_eq!(m_task.await?, Ok(()));
            drop(sr_tx);
            let _ = sp_routes
                .drain_background_tasks(Duration::from_secs(2))
                .await;
        }
        drop(_sp_router);
        Ok(())
    }
}
