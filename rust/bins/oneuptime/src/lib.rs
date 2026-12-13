//! Unified multi-role `oneuptime` server & migration CLI binary.

mod migrate;
mod ops;

use axum::Router;
use clap::{Parser, Subcommand};
use ou_app::EnterpriseModule;
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_runtime::{init_tracing_on, LogStream, RuntimeState, ShutdownController};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::TcpListener;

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
    if config.role == AppRole::Home {
        let home_cfg = ou_home::HomeServerConfig {
            host: config.host.clone(),
            home_url: format!("{}://{}", config.http_protocol, config.host),
            ..ou_home::HomeServerConfig::default()
        };
        let home_state = ou_home::HomeState::new(home_cfg)?;
        return Ok(ou_home::build_home_router(home_state, state));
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
    Ok(server.router)
}

/// Binds and serves the `oneuptime` HTTP server until `shutdown_signal` fires.
pub async fn serve_with_shutdown(
    config: &AppConfig,
    env: &EnvSource,
    state: RuntimeState,
    shutdown_signal: ou_runtime::ShutdownSignal,
    enterprise: Enterprise,
) -> Result<String, String> {
    let router = build_app_router(config, env, state.clone(), enterprise).await?;
    let addr = format!("{}:{}", config.bind_host, config.port);
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;
    let local_addr = listener.local_addr().map_or(addr, |a| a.to_string());

    state.gate().open();
    tracing::info!(role = %config.role, %local_addr, "oneuptime server listening");

    let _ = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal.wait())
        .await;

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

/// Parses CLI + environment and executes `oneuptime` wired to OS Ctrl-C shutdown.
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
    run_cli_with_shutdown(args, env, shutdown, enterprise).await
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
}
