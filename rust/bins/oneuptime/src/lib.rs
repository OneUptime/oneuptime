//! Unified multi-role `oneuptime` server & migration CLI binary.

mod migrate;
mod ops;

use axum::Router;
use clap::{Parser, Subcommand};
use ou_app::EnterpriseModule;
use ou_config::{AppConfig, AppRole, EnvSource, FeatureSet};
use ou_runtime::{init_tracing_on, LogStream, RuntimeState, ShutdownController, StartupGate};
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

/// Maximum time the HTTP server waits for lingering connections (such as a
/// client that opened a TCP socket and sent only half a request) to finish
/// after a shutdown signal arrives before cutting them (`#13914`, matching
/// Runner's `METRICS_SERVER_DRAIN_MS` and Node's `HttpServerDrain`).
pub const HTTP_DRAIN_TIMEOUT: Duration = Duration::from_secs(5);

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
    },
    /// Generate (or `--check`) the OpenAPI spec, Terraform & Crossplane providers, MCP tool
    /// schemas and TypeScript SDK from ou-schema-ir (`ou_codegen::generate`).
    Generate(ou_codegen::GenerateArgs),
    /// `oneuptime doctor`, `backup` and `restore`: what a self-hoster runs on a Docker Compose install.
    #[command(flatten)]
    Ops(ou_ops::OpsCommand),
}

/// Resolves the optional bind address for the native OTLP/gRPC listener (`:4317`)
/// when `FeatureSet::Telemetry` is enabled.
///
/// Honors `RECEIVES_INGRESS_TRAFFIC=false` (disabling the listener, matching
/// Node's `TelemetryListeners`) and reads `OTLP_GRPC_PORT` (falling back to
/// `ONEUPTIME_OTLP_GRPC_PORT`). Unset, blank, `"off"`, or `"false"` disables
/// the listener so processes without an explicit gRPC port never collide.
pub fn otlp_grpc_bind_addr(
    config: &AppConfig,
    env: &EnvSource,
) -> Result<Option<SocketAddr>, String> {
    if !config.enabled_features.contains(&FeatureSet::Telemetry) {
        return Ok(None);
    }
    if env
        .get("RECEIVES_INGRESS_TRAFFIC")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("false"))
    {
        tracing::info!(
            "RECEIVES_INGRESS_TRAFFIC=false: skipping OTLP gRPC listener because this process receives no external ingress traffic"
        );
        return Ok(None);
    }
    let Some(raw) = env
        .get_non_empty("OTLP_GRPC_PORT")
        .or_else(|| env.get_non_empty("ONEUPTIME_OTLP_GRPC_PORT"))
    else {
        return Ok(None);
    };
    if raw.eq_ignore_ascii_case("off") || raw.eq_ignore_ascii_case("false") {
        return Ok(None);
    }
    if let Ok(addr) = raw.parse::<SocketAddr>() {
        return Ok(Some(addr));
    }
    if let Ok(port) = raw.parse::<u16>() {
        let ip = config.bind_host.parse::<IpAddr>().map_err(|e| {
            format!(
                "invalid BIND_HOST '{}' for OTLP gRPC listener: {e}",
                config.bind_host
            )
        })?;
        return Ok(Some(SocketAddr::new(ip, port)));
    }
    Err(format!("invalid OTLP gRPC port '{raw}'"))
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
        workers: None,
        realtime: None,
        otlp: None,
        mcp_broadcaster: None,
        email_event_secrets: Default::default(),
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

async fn build_app_server(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    enterprise: Enterprise,
) -> Result<(Router, Option<ou_app::Routes>), String> {
    if config.role == AppRole::Home {
        let home_cfg = ou_home::HomeServerConfig {
            host: config.host.clone(),
            home_url: format!("{}://{}", config.http_protocol, config.host),
            ..ou_home::HomeServerConfig::default()
        };
        let home_state = ou_home::HomeState::new(home_cfg)?;
        return Ok((ou_home::build_home_router(home_state, state), None));
    }
    if is_stateless_docs_only(config) {
        return build_stateless_docs_server(config, env, state, enterprise).await;
    }
    let mut boot_steps = Vec::new();
    if config.run_database_migrations_on_boot {
        let migrate_env = env.clone();
        boot_steps.push(ou_app::BootStep::new(
            "the database migrations",
            move || {
                let env = migrate_env.clone();
                async move {
                    let options = migrate::MigrateOptions {
                        dry_run: false,
                        allow_major_skip: false,
                    };
                    migrate::run_migrate(&env, options).await
                }
            },
        ));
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
        datastore_wait: std::time::Duration::from_secs(300),
        health_interval: std::time::Duration::from_secs(5),
        // None from the Community build, which nothing in ee/ is linked
        // into: it runs the Community Edition, and refuses to start where
        // Node's Community image does. The Enterprise build passes its module.
        enterprise,
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok((server.router, Some(server.routes)))
}

/// Builds the Axum router for the configured `oneuptime` server role: the
/// home role's site, or the routers `ou_app` composes for the role's
/// feature sets on the datastores `env` names, applying the schema
/// migrations first when `RUN_DATABASE_MIGRATIONS_ON_BOOT` asks for it.
pub async fn build_app_router(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    enterprise: Enterprise,
) -> Result<Router, String> {
    build_app_server(config, env, state, enterprise)
        .await
        .map(|(router, _)| router)
}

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
    let serve_shutdown = shutdown_signal.clone();
    let mut server_task = tokio::spawn(async move {
        let _ = axum::serve(listener, router)
            .with_graceful_shutdown(serve_shutdown.wait())
            .await;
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

/// Binds and serves the `oneuptime` HTTP server (and the native OTLP/gRPC
/// server when `FeatureSet::Telemetry` and an OTLP gRPC port are configured)
/// until `shutdown_signal` fires, enforcing [`HTTP_DRAIN_TIMEOUT`].
pub async fn serve_with_shutdown(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    shutdown_signal: ou_runtime::ShutdownSignal,
    enterprise: Enterprise,
) -> Result<String, String> {
    serve_with_shutdown_and_drain(
        config,
        env,
        state,
        shutdown_signal,
        enterprise,
        HTTP_DRAIN_TIMEOUT,
    )
    .await
}

/// [`serve_with_shutdown`] with a caller-chosen bounded drain window.
pub async fn serve_with_shutdown_and_drain(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    shutdown_signal: ou_runtime::ShutdownSignal,
    enterprise: Enterprise,
    drain_timeout: Duration,
) -> Result<String, String> {
    let grpc_addr = otlp_grpc_bind_addr(config, env)?;
    let (router, routes) = build_app_server(config, env, state.clone(), enterprise).await?;
    let addr = format!("{}:{}", config.bind_host, config.port);
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;
    let local_addr = listener.local_addr().map_or(addr, |a| a.to_string());

    let grpc_task = match (grpc_addr, routes) {
        (Some(grpc_addr), Some(routes)) => {
            let mut otlp_rx = routes.subscribe_otlp_service();
            let wait_shutdown = shutdown_signal.clone();
            let run_shutdown = shutdown_signal.clone();
            Some(tokio::spawn(async move {
                let service = tokio::select! {
                    res = otlp_rx.wait_for(Option::is_some) => match res {
                        Ok(guard) => guard.clone(),
                        Err(_) => None,
                    },
                    () = wait_shutdown.wait() => None,
                };
                let Some(service) = service else {
                    return Ok::<(), String>(());
                };
                let handle = ou_telemetry::spawn_production_otlp_grpc_server(grpc_addr, service)
                    .await
                    .map_err(|e| {
                        let msg = format!("failed to bind OTLP gRPC listener {grpc_addr}: {e}");
                        tracing::error!("{msg}");
                        msg
                    })?;
                let bound = handle.local_addr;
                tracing::info!(%bound, "OTLP gRPC server listening");
                run_shutdown.wait().await;
                handle.shutdown().await;
                tracing::info!(%bound, "OTLP gRPC server stopped");
                Ok(())
            }))
        }
        _ => None,
    };

    state.gate().open();
    tracing::info!(role = %config.role, %local_addr, "oneuptime server listening");

    let gate_shutdown = shutdown_signal.clone();
    let gate_ref = state.gate().clone();
    let gate_task = tokio::spawn(async move {
        gate_shutdown.wait().await;
        gate_ref.begin_shutdown();
    });

    serve_router_with_bounded_drain(listener, router, shutdown_signal, drain_timeout).await;
    gate_task.abort();

    if let Some(mut task) = grpc_task {
        match tokio::time::timeout(drain_timeout, &mut task).await {
            Ok(Ok(Ok(()))) => {}
            Ok(Ok(Err(err))) => return Err(err),
            Ok(Err(err)) => return Err(format!("OTLP gRPC server task failed: {err}")),
            Err(_) => {
                tracing::warn!(
                    drain_ms = drain_timeout.as_millis() as u64,
                    "OTLP gRPC server did not finish draining within timeout; aborting task"
                );
                task.abort();
                let _ = task.await;
            }
        }
    }

    Ok(format!("stopped {local_addr}"))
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
    args: Vec<std::ffi::OsString>,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
    enterprise: Enterprise,
) -> Result<String, String> {
    let cli = Cli::try_parse_from(args).map_err(|e| e.to_string())?;
    if cli.command.as_ref().is_some_and(ops::is_ops_command) {
        return Err(ops::refused());
    }
    let _ = format!("{cli:?}");
    if let Some(Command::Generate(ref args)) = cli.command {
        return ou_codegen::run_generate(args).map_err(|e| e.to_string());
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
        LogStream::Stdout
    };
    init_tracing_on(config.json_logs, logs);

    if let Some(Command::Migrate {
        dry_run,
        allow_major_skip,
    }) = cli.command
    {
        return migrate::run_migrate(
            env,
            migrate::MigrateOptions {
                dry_run,
                allow_major_skip,
            },
        )
        .await;
    }

    if cli.check_config {
        return Ok(serde_json::to_string(&config).unwrap_or_default());
    }

    let app_name = match config.role {
        AppRole::Home => "home",
        AppRole::Probe => "probe",
        _ => "api",
    };
    let commit = env
        .get_non_empty("GIT_SHA")
        .unwrap_or_else(|| "dev".to_string());
    let state = RuntimeState::new(
        app_name,
        config.product_name.clone(),
        env!("CARGO_PKG_VERSION"),
        commit,
    );
    let signal = shutdown.subscribe();

    if config.role == AppRole::Probe {
        let probe_cfg =
            ou_probe::config::ProbeConfig::from_env(env, cli.port).map_err(|e| e.to_string())?;
        return Box::pin(ou_probe::daemon::run_probe_daemon_with_shutdown(
            probe_cfg, state, signal,
        ))
        .await;
    }

    serve_with_shutdown(&config, env, state, signal, enterprise).await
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
#[tokio::main]
pub async fn run(enterprise: Enterprise) -> ExitCode {
    if let Some(code) = ops::run_ops_command(std::env::args_os().collect()).await {
        return ExitCode::from(code);
    }
    let mut env = EnvSource::from_process_env();
    match &mut env {
        Ok(env) => match run_cli(std::env::args_os(), env, enterprise).await {
            Ok(output) => {
                println!("{output}");
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("{err}");
                ExitCode::FAILURE
            }
        },
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use axum::Json;
    use http_body_util::BodyExt;
    use serde_json::json;
    use std::future::IntoFuture;
    use tempfile::tempdir;
    use tower::ServiceExt;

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
    async fn runtime_info_endpoint_returns_active_role() -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AppConfig::from_env(&EnvSource::new(), Some(AppRole::StatusPage), None)?;
        let state = RuntimeState::new("api", "OneUptime", "18.7.0", "dev");
        state.gate().open();
        let app = build_app_router(&cfg, &EnvSource::new(), state, None).await?;

        let resp = app
            .oneshot(
                Request::builder()
                    .uri("/api/runtime-info")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = resp.into_body().collect().await?.to_bytes();
        let parsed: serde_json::Value = serde_json::from_slice(&body)?;
        assert_eq!(parsed["role"], "status-page");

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

        // Unset / empty / off / false leaves OTLP gRPC closed.
        for val in ["", "off", "false", "FALSE"] {
            let env = EnvSource::from_pairs([("ONEUPTIME_OTLP_GRPC_PORT", val)]);
            let cfg = AppConfig::from_env(&env, Some(AppRole::Ingest), None)?;
            assert_eq!(otlp_grpc_bind_addr(&cfg, &env)?, None);
        }

        // RECEIVES_INGRESS_TRAFFIC=false disables OTLP gRPC listener.
        let no_ingress = EnvSource::from_pairs([
            ("RECEIVES_INGRESS_TRAFFIC", "false"),
            ("ONEUPTIME_OTLP_GRPC_PORT", "4317"),
        ]);
        let no_ingress_cfg = AppConfig::from_env(&no_ingress, Some(AppRole::Ingest), None)?;
        assert_eq!(otlp_grpc_bind_addr(&no_ingress_cfg, &no_ingress)?, None);

        // Numeric port combines with BIND_HOST.
        let port_env = EnvSource::from_pairs([
            ("BIND_HOST", "127.0.0.1"),
            ("ONEUPTIME_OTLP_GRPC_PORT", "4317"),
        ]);
        let port_cfg = AppConfig::from_env(&port_env, Some(AppRole::Ingest), None)?;
        assert_eq!(
            otlp_grpc_bind_addr(&port_cfg, &port_env)?,
            Some("127.0.0.1:4317".parse()?)
        );

        // Explicit SocketAddr in OTLP_GRPC_PORT overrides ONEUPTIME_OTLP_GRPC_PORT.
        let override_env = EnvSource::from_pairs([
            ("ONEUPTIME_OTLP_GRPC_PORT", "4317"),
            ("OTLP_GRPC_PORT", "127.0.0.1:0"),
        ]);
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

    #[tokio::test]
    async fn serve_with_shutdown_starts_and_drains_otlp_grpc_listener_when_configured(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, _pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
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

        // Wait until the native OTLP/gRPC listener binds and accepts a TCP connection.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            if tokio::net::TcpStream::connect(grpc_addr).await.is_ok() {
                break;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "timed out waiting for OTLP gRPC listener on {grpc_addr}"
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
        use axum::routing::get;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

    #[tokio::test]
    async fn serve_with_shutdown_and_drain_cuts_half_sent_request_and_marks_gate_shutting_down(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use tokio::io::AsyncWriteExt;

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
}
