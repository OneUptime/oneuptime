//! Standalone `oneuptime-home` binary serving `oneuptime.com` (Phase 1).

use clap::Parser;
use ou_config::{AppConfig, AppRole, ConfigWarning, EnvSource};
use ou_home::{
    build_home_router, spawn_home_background_jobs, HomeJobsConfig, HomeServerConfig, HomeState,
    DEFAULT_HSTS_MAX_AGE_SECONDS, DEFAULT_TRUSTED_PROXY_HOPS,
};
use ou_runtime::listen::{address, listen};
use ou_runtime::printing::{self, print_last};
use ou_runtime::{
    init_tracing, LogOutput, LogStream, RuntimeState, ShutdownController, ShutdownSignal,
    StartupGate,
};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
#[cfg(unix)]
use tokio::signal::unix::{signal, SignalKind};

/// CLI flags for `oneuptime-home`.
#[derive(Debug, Parser)]
#[command(
    name = "oneuptime-home",
    version,
    about = "OneUptime standalone marketing site and blog server"
)]
pub struct HomeCli {
    /// Listen port override (defaults to `PORT` / `HOME_PORT` / `1444`).
    #[arg(long)]
    pub port: Option<u16>,
    /// Optional `config.env` file path loaded before environment variables.
    #[arg(long)]
    pub env_file: Option<PathBuf>,
    /// Validate configuration and exit.
    #[arg(long)]
    pub check_config: bool,
    /// Path to `packages/Home/Static` directory.
    #[arg(long)]
    pub static_dir: Option<PathBuf>,
    /// Path to `packages/Home/build/tailwind` directory.
    #[arg(long)]
    pub tailwind_dir: Option<PathBuf>,
    /// Path to cloned `OneUptime/blog` checkout.
    #[arg(long)]
    pub blog_dir: Option<PathBuf>,
    /// Disable periodic UpdateBlog and GitHub stats background jobs.
    #[arg(long)]
    pub disable_background_jobs: bool,
}

fn first_existing_dir(candidates: &[&str]) -> Option<PathBuf> {
    candidates.iter().map(PathBuf::from).find(|p| p.is_dir())
}

fn first_existing_file(candidates: &[&str]) -> Option<PathBuf> {
    candidates.iter().map(PathBuf::from).find(|p| p.is_file())
}

fn resolve_opt_dir(
    cli_val: Option<PathBuf>,
    env: &EnvSource,
    env_key: &str,
    defaults: &[&str],
) -> Option<PathBuf> {
    cli_val
        .or_else(|| env.get_non_empty(env_key).map(PathBuf::from))
        .or_else(|| first_existing_dir(defaults))
}

fn resolve_opt_file(env: &EnvSource, env_key: &str, defaults: &[&str]) -> Option<PathBuf> {
    env.get_non_empty(env_key)
        .map(PathBuf::from)
        .or_else(|| first_existing_file(defaults))
}

/// Builds `HomeServerConfig` from validated `AppConfig`, `EnvSource`, and CLI path overrides,
/// auto-discovering standard container paths (`/usr/src/...`) when present on disk. A setting
/// that falls back to its default is added to `warnings`.
pub fn build_home_config(
    app_config: &AppConfig,
    env: &EnvSource,
    cli: &HomeCli,
    warnings: &mut Vec<ConfigWarning>,
) -> HomeServerConfig {
    let host = app_config.host.clone();
    let home_url = format!("{}://{host}", app_config.http_protocol);
    // As `GoogleTagManagerEnabled` in EnvironmentConfig.ts: only where billing is on (exactly
    // "true"), so a self-hosted install never loads googletagmanager.com; on there by default.
    let billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, warnings);
    let enable_gtm =
        billing_enabled && env.parse_switch("GOOGLE_TAG_MANAGER_ENABLED", true, false, warnings);
    let disable_mcp_oauth = env.parse_switch("DISABLE_MCP_OAUTH", false, false, warnings);
    let app_port = env.parse_port("APP_PORT", 3002, warnings);
    let api_host = env
        .get_non_empty("SERVER_APP_HOSTNAME")
        .map(|raw| {
            let trimmed = raw.trim();
            if trimmed.starts_with('[') {
                if trimmed.contains("]:") {
                    trimmed.to_string()
                } else {
                    format!("{trimmed}:{app_port}")
                }
            } else if trimmed.contains(':') {
                trimmed.to_string()
            } else {
                format!("{trimmed}:{app_port}")
            }
        })
        .or_else(|| env.get_non_empty("APP_API_HOSTNAME"))
        .unwrap_or_else(|| format!("app:{app_port}"));

    let blog_root = cli
        .blog_dir
        .clone()
        .or_else(|| env.get_non_empty("BLOG_ROOT_PATH").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/usr/src/blog"));

    // Said when it falls back, as `TrustedProxyHops` in EnvironmentConfig.ts is.
    let trusted_proxy_hops = env.get_non_empty("TRUSTED_PROXY_HOPS").map_or(
        DEFAULT_TRUSTED_PROXY_HOPS,
        |raw| {
            raw.parse::<usize>().unwrap_or_else(|_| {
                warnings.push(ConfigWarning {
                    key: "TRUSTED_PROXY_HOPS".to_string(),
                    message: format!("invalid proxy hop count '{raw}' (expected a whole number, 0 or more), falling back to {DEFAULT_TRUSTED_PROXY_HOPS}"),
                });
                DEFAULT_TRUSTED_PROXY_HOPS
            })
        },
    );
    let hsts_max_age_seconds = env
        .get_non_empty("HSTS_MAX_AGE_SECONDS")
        .and_then(|raw| {
            let trimmed = raw.trim();
            if !trimmed.is_empty() && trimmed.bytes().all(|b| b.is_ascii_digit()) {
                trimmed.parse::<u64>().ok()
            } else {
                None
            }
        })
        .unwrap_or(DEFAULT_HSTS_MAX_AGE_SECONDS);

    HomeServerConfig {
        host,
        home_url,
        enable_google_tag_manager: enable_gtm,
        mcp_oauth_enabled: !disable_mcp_oauth,
        static_dir: resolve_opt_dir(
            cli.static_dir.clone(),
            env,
            "HOME_STATIC_DIR",
            &["/usr/src/app/Static", "Static"],
        ),
        tailwind_dir: resolve_opt_dir(
            cli.tailwind_dir.clone(),
            env,
            "HOME_TAILWIND_DIR",
            &["/usr/src/app/build/tailwind", "build/tailwind"],
        ),
        blog_root,
        blog_history_root: resolve_opt_dir(
            None,
            env,
            "BLOG_HISTORY_PATH",
            &["/usr/src/blog-history"],
        ),
        install_script_path: resolve_opt_file(
            env,
            "INSTALL_SCRIPT_PATH",
            &["/usr/src/app/Scripts/Install.sh", "Scripts/Install.sh"],
        ),
        compose_quickstart_path: resolve_opt_file(
            env,
            "COMPOSE_QUICKSTART_PATH",
            &["/usr/src/compose.quickstart.yml", "compose.quickstart.yml"],
        ),
        compose_seccomp_path: resolve_opt_file(
            env,
            "COMPOSE_SECCOMP_PATH",
            &[
                "/usr/src/compose.quickstart.seccomp.json",
                "compose.quickstart.seccomp.json",
            ],
        ),
        vendor_assets_dir: resolve_opt_dir(
            None,
            env,
            "VENDOR_ASSETS_DIR",
            &["/usr/src/Common/Static/Vendor"],
        ),
        brand_assets_dir: resolve_opt_dir(
            None,
            env,
            "BRAND_ASSETS_DIR",
            &["/usr/src/Common/Static/Brand"],
        ),
        mermaid_assets_dir: resolve_opt_dir(
            None,
            env,
            "MERMAID_ASSETS_DIR",
            &["/usr/src/Common/build/mermaid-browser"],
        ),
        reseller_inquiry_email: env.get_non_empty("RESELLER_INQUIRY_EMAIL"),
        notification_email_url: format!("http://{api_host}/api/notification/email/send"),
        cluster_key: env.get_non_empty("ONEUPTIME_SECRET"),
        trusted_proxy_hops,
        hsts_max_age_seconds,
    }
}

/// Builds `HomeJobsConfig` from environment and CLI flags. A setting that falls back to its
/// default is added to `warnings`.
pub fn build_jobs_config(
    env: &EnvSource,
    cli: &HomeCli,
    warnings: &mut Vec<ConfigWarning>,
) -> HomeJobsConfig {
    let is_dev = env.parse_switch("IS_DEVELOPMENT", false, false, warnings);
    let disabled = cli.disable_background_jobs
        || env.parse_switch("HOME_DISABLE_BACKGROUND_JOBS", false, false, warnings);
    HomeJobsConfig::for_environment(is_dev, !disabled)
}

/// Binds and serves `oneuptime-home` (plus optional background jobs) until `shutdown` triggers.
pub async fn serve_home_with_shutdown(
    app_config: &AppConfig,
    home_config: HomeServerConfig,
    jobs_config: HomeJobsConfig,
    runtime_state: RuntimeState,
    shutdown: Arc<ShutdownController>,
) -> Result<String, String> {
    let state = HomeState::new(home_config)?;
    let bg_handles = spawn_home_background_jobs(
        state.clone(),
        jobs_config,
        shutdown.subscribe(),
        shutdown.subscribe(),
    );
    let router = build_home_router(state, runtime_state.clone());
    let addr = address(&app_config.bind_host, app_config.port);
    let listener = listen(&app_config.bind_host, app_config.port)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;
    let local_addr = listener.local_addr().map_or(addr, |a| a.to_string());

    runtime_state.gate().open();
    tracing::info!(%local_addr, "oneuptime-home listening");

    let shutdown_signal: ShutdownSignal = shutdown.subscribe();
    let _ = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal.wait())
    .await;

    shutdown.trigger(runtime_state.gate());
    for handle in bg_handles {
        let _ = handle.await;
    }
    Ok(format!("stopped {local_addr}"))
}

/// Installs OS `SIGINT` / `SIGTERM` handlers forwarding into `shutdown` + `gate`. Both are
/// registered before this returns, so a signal sent once the server is listening drains it
/// (instead of the default action killing the process).
#[cfg(unix)]
fn spawn_os_signal_handler(
    shutdown: Arc<ShutdownController>,
    gate: StartupGate,
) -> Result<(), String> {
    const CANNOT_LISTEN: &str = "cannot listen for SIGINT/SIGTERM";
    let mut sigint = signal(SignalKind::interrupt()).ok().ok_or(CANNOT_LISTEN)?;
    let mut sigterm = signal(SignalKind::terminate()).ok().ok_or(CANNOT_LISTEN)?;
    tokio::spawn(async move {
        let received = tokio::select! {
            _ = sigint.recv() => "SIGINT",
            _ = sigterm.recv() => "SIGTERM",
        };
        tracing::info!("received {received}; draining oneuptime-home");
        shutdown.trigger(&gate);
    });
    Ok(())
}

/// Installs a Ctrl-C handler forwarding into `shutdown` + `gate`.
#[cfg(not(unix))]
fn spawn_os_signal_handler(
    shutdown: Arc<ShutdownController>,
    gate: StartupGate,
) -> Result<(), String> {
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        tracing::info!("received Ctrl-C; draining oneuptime-home");
        shutdown.trigger(&gate);
    });
    Ok(())
}

/// Wires shutdown signals into a server's `ShutdownController` and readiness gate before it
/// starts listening: the OS handlers in production, none in tests.
pub type SignalInstaller = fn(Arc<ShutdownController>, StartupGate) -> Result<(), String>;

/// Runs `oneuptime-home` CLI with a caller-supplied `ShutdownController`.
pub async fn run_home_cli_with_shutdown<I, T>(
    args: I,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
    install_signals: SignalInstaller,
) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = HomeCli::try_parse_from(args).map_err(|e| e.to_string())?;
    run_home_cli(cli, env, shutdown, install_signals).await
}

async fn run_home_cli(
    cli: HomeCli,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
    install_signals: SignalInstaller,
) -> Result<String, String> {
    if let Some(ref env_file) = cli.env_file {
        env.load_dotenv_file(env_file).map_err(|e| e.to_string())?;
    }
    env.expand_secret_files().map_err(|e| e.to_string())?;

    let config =
        AppConfig::from_env(env, Some(AppRole::Home), cli.port).map_err(|e| e.to_string())?;
    if !cli.check_config {
        // What runs on does not wait for whoever reads its log.
        printing::start_thread();
    }
    init_tracing(LogOutput {
        service: "home",
        json: config.json_logs,
        stream: LogStream::Stdout,
    });
    if cli.check_config {
        return Ok(serde_json::to_string(&config).unwrap_or_default());
    }

    let mut warnings = config.warnings.clone();
    let home_cfg = build_home_config(&config, env, &cli, &mut warnings);
    let jobs_cfg = build_jobs_config(env, &cli, &mut warnings);
    ou_http_kit::warn_if_nothing_is_checked();
    // Each setting that fell back to its default is said once at boot, as StartServer.ts does.
    for warning in &warnings {
        tracing::warn!("{}: {}", warning.key, warning.message);
    }
    let commit = env
        .get_non_empty("GIT_SHA")
        .unwrap_or_else(|| "dev".to_string());
    let runtime = RuntimeState::new(
        "home",
        config.product_name.clone(),
        env.app_version(),
        commit,
    );
    install_signals(shutdown.clone(), runtime.gate().clone())?;
    serve_home_with_shutdown(&config, home_cfg, jobs_cfg, runtime, shutdown).await
}

fn main() -> ExitCode {
    ou_runtime::start_program();
    let cli = HomeCli::try_parse_from(std::env::args_os()).ok();
    // Before there is a thread that could read the environment while the file's settings are put
    // into it.
    let env = match cli.and_then(|cli| cli.env_file) {
        Some(file) => EnvSource::from_process_env_and(&file),
        None => EnvSource::from_process_env(),
    };
    match env {
        Ok(env) => run(env),
        Err(err) => {
            print_last(LogStream::Stderr, &err.to_string());
            ExitCode::FAILURE
        }
    }
}

/// Runs the program with `env`, its environment.
#[tokio::main]
async fn run(mut env: EnvSource) -> ExitCode {
    let shutdown = Arc::new(ShutdownController::new());
    match run_home_cli_with_shutdown(
        std::env::args_os(),
        &mut env,
        shutdown,
        spawn_os_signal_handler,
    )
    .await
    {
        Ok(out) => {
            print_last(LogStream::Stdout, &out);
            ExitCode::SUCCESS
        }
        Err(err) => {
            print_last(LogStream::Stderr, &err);
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::IntoFuture;
    use std::time::Duration;
    use tokio::net::TcpListener;

    /// Tests never install process-wide signal handlers.
    fn no_signals(_: Arc<ShutdownController>, _: StartupGate) -> Result<(), String> {
        Ok(())
    }

    #[tokio::test]
    async fn home_cli_check_config_and_live_serve_shutdown(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut env = EnvSource::new();
        let shutdown = Arc::new(ShutdownController::new());
        let out = run_home_cli_with_shutdown(
            ["oneuptime-home", "--check-config"],
            &mut env,
            shutdown.clone(),
            no_signals,
        )
        .await?;
        assert!(out.contains("\"role\":\"home\""));
        assert!(out.contains("\"port\":1444"));

        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--port", "0"],
            &mut env,
            shutdown.clone(),
            no_signals,
        )
        .await
        .is_err());

        assert!(run_home_cli_with_shutdown(
            [
                "oneuptime-home",
                "--env-file",
                "/nonexistent.env",
                "--check-config"
            ],
            &mut env,
            shutdown.clone(),
            no_signals,
        )
        .await
        .is_err());

        // Live server bind on ephemeral port + graceful shutdown
        let mut live_cfg = AppConfig::from_env(
            &EnvSource::from_pairs([("BIND_HOST", "127.0.0.1")]),
            Some(AppRole::Home),
            None,
        )?;
        live_cfg.port = 0;
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "dev");
        let gate = runtime.gate().clone();
        let ctrl = Arc::new(ShutdownController::new());
        let home_cfg = HomeServerConfig::default();
        let jobs_cfg = HomeJobsConfig::for_environment(false, false);
        let ctrl_for_srv = ctrl.clone();
        let handle = tokio::spawn(async move {
            serve_home_with_shutdown(&live_cfg, home_cfg, jobs_cfg, runtime, ctrl_for_srv).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        ctrl.trigger(&gate);
        let stopped = tokio::time::timeout(std::time::Duration::from_secs(10), handle).await???;
        assert!(stopped.starts_with("stopped 127.0.0.1:"));

        // Jobs config parsing (dev vs disabled)
        let cli_disabled =
            HomeCli::try_parse_from(["oneuptime-home", "--disable-background-jobs"])?;
        let mut warnings = Vec::new();
        assert!(!build_jobs_config(&env, &cli_disabled, &mut warnings).enabled);
        let dev_env = EnvSource::from_pairs([("IS_DEVELOPMENT", "true")]);
        let cli_default = HomeCli::try_parse_from(["oneuptime-home"])?;
        assert!(build_jobs_config(&dev_env, &cli_default, &mut warnings).enabled);
        assert!(warnings.is_empty(), "{warnings:?}");

        // Missing *_FILE secret fails cleanly
        let mut bad_secret_env =
            EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", "/nonexistent/secret.txt")]);
        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--check-config"],
            &mut bad_secret_env,
            shutdown.clone(),
            no_signals,
        )
        .await
        .is_err());

        // Invalid bind address returns error cleanly
        let mut bad_env = EnvSource::from_pairs([("BIND_HOST", "256.256.256.256")]);
        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--port", "1444"],
            &mut bad_env,
            shutdown,
            no_signals,
        )
        .await
        .is_err());
        Ok(())
    }

    fn home_config_with_warnings(
        pairs: &[(&str, &str)],
    ) -> Result<(HomeServerConfig, Vec<ConfigWarning>), Box<dyn std::error::Error>> {
        let env = EnvSource::from_pairs(pairs.iter().copied());
        let app_config = AppConfig::from_env(&env, Some(AppRole::Home), None)?;
        let cli = HomeCli::try_parse_from(["oneuptime-home"])?;
        let mut warnings = Vec::new();
        let cfg = build_home_config(&app_config, &env, &cli, &mut warnings);
        Ok((cfg, warnings))
    }

    fn home_config_from(
        pairs: &[(&str, &str)],
    ) -> Result<HomeServerConfig, Box<dyn std::error::Error>> {
        Ok(home_config_with_warnings(pairs)?.0)
    }

    #[test]
    fn settings_that_fall_back_to_their_defaults_are_reported(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (cfg, warnings) = home_config_with_warnings(&[
            ("TRUSTED_PROXY_HOPS", "-1"),
            ("DISABLE_MCP_OAUTH", "maybe"),
        ])?;
        assert_eq!(cfg.trusted_proxy_hops, DEFAULT_TRUSTED_PROXY_HOPS);
        assert!(cfg.mcp_oauth_enabled);
        let said: Vec<String> = warnings
            .iter()
            .map(|w| format!("{}: {}", w.key, w.message))
            .collect();
        assert_eq!(
            said,
            [
                "DISABLE_MCP_OAUTH: Invalid environment variable DISABLE_MCP_OAUTH=\"maybe\" (expected true or false). Falling back to default false. Set DISABLE_MCP_OAUTH=true or DISABLE_MCP_OAUTH=false.",
                "TRUSTED_PROXY_HOPS: invalid proxy hop count '-1' (expected a whole number, 0 or more), falling back to 1",
            ]
        );
        // A good value, or none, says nothing.
        assert!(home_config_with_warnings(&[("TRUSTED_PROXY_HOPS", "2")])?
            .1
            .is_empty());
        let cli = HomeCli::try_parse_from(["oneuptime-home"])?;
        let mut jobs_warnings = Vec::new();
        let dev = EnvSource::from_pairs([("IS_DEVELOPMENT", "sometimes")]);
        // An unreadable IS_DEVELOPMENT is production, where the jobs run.
        assert!(build_jobs_config(&dev, &cli, &mut jobs_warnings).enabled);
        assert_eq!(jobs_warnings.len(), 1, "{jobs_warnings:?}");
        assert_eq!(jobs_warnings[0].key, "IS_DEVELOPMENT");
        Ok(())
    }

    #[test]
    fn proxy_hops_and_hsts_max_age_come_from_the_environment(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = home_config_from(&[
            ("TRUSTED_PROXY_HOPS", " 2 "),
            ("HSTS_MAX_AGE_SECONDS", " 600 "),
        ])?;
        assert_eq!(cfg.trusted_proxy_hops, 2);
        assert_eq!(cfg.hsts_max_age_seconds, 600);

        // 0 is how an installation tells browsers to forget the HTTPS rule.
        let cfg = home_config_from(&[("TRUSTED_PROXY_HOPS", "0"), ("HSTS_MAX_AGE_SECONDS", "0")])?;
        assert_eq!(cfg.trusted_proxy_hops, 0);
        assert_eq!(cfg.hsts_max_age_seconds, 0);
        Ok(())
    }

    #[test]
    fn app_api_host_reads_server_app_hostname_and_app_port_with_fallback(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Default when neither SERVER_APP_HOSTNAME nor APP_API_HOSTNAME is set.
        assert_eq!(
            home_config_from(&[])?.notification_email_url,
            "http://app:3002/api/notification/email/send"
        );

        // Kubernetes sets SERVER_APP_HOSTNAME and optionally APP_PORT.
        assert_eq!(
            home_config_from(&[("SERVER_APP_HOSTNAME", "oneuptime-app")])?.notification_email_url,
            "http://oneuptime-app:3002/api/notification/email/send"
        );
        assert_eq!(
            home_config_from(&[
                ("SERVER_APP_HOSTNAME", "oneuptime-app"),
                ("APP_PORT", "4000"),
            ])?
            .notification_email_url,
            "http://oneuptime-app:4000/api/notification/email/send"
        );
        // Hostname already carrying a port is preserved verbatim.
        assert_eq!(
            home_config_from(&[
                ("SERVER_APP_HOSTNAME", "oneuptime-app:4500"),
                ("APP_PORT", "4000"),
            ])?
            .notification_email_url,
            "http://oneuptime-app:4500/api/notification/email/send"
        );
        // Falls back to APP_API_HOSTNAME when SERVER_APP_HOSTNAME is unset.
        assert_eq!(
            home_config_from(&[("APP_API_HOSTNAME", "custom-app:3002")])?.notification_email_url,
            "http://custom-app:3002/api/notification/email/send"
        );
        // SERVER_APP_HOSTNAME takes precedence over APP_API_HOSTNAME.
        assert_eq!(
            home_config_from(&[
                ("SERVER_APP_HOSTNAME", "k8s-app"),
                ("APP_PORT", "3002"),
                ("APP_API_HOSTNAME", "legacy-app:3002"),
            ])?
            .notification_email_url,
            "http://k8s-app:3002/api/notification/email/send"
        );
        // Custom APP_PORT applies to the default app hostname too.
        assert_eq!(
            home_config_from(&[("APP_PORT", "3010")])?.notification_email_url,
            "http://app:3010/api/notification/email/send"
        );
        Ok(())
    }

    #[test]
    fn google_tag_manager_loads_only_where_billing_is_on() -> Result<(), Box<dyn std::error::Error>>
    {
        let cases: [(&[(&str, &str)], bool); 6] = [
            // Self-hosted: never, even when asked for.
            (&[], false),
            (&[("GOOGLE_TAG_MANAGER_ENABLED", "true")], false),
            // Billing is on only for exactly "true".
            (&[("BILLING_ENABLED", "TRUE")], false),
            // The hosted product: on unless turned off.
            (&[("BILLING_ENABLED", "true")], true),
            (
                &[
                    ("BILLING_ENABLED", "true"),
                    ("GOOGLE_TAG_MANAGER_ENABLED", "false"),
                ],
                false,
            ),
            (
                &[
                    ("BILLING_ENABLED", "true"),
                    ("GOOGLE_TAG_MANAGER_ENABLED", " True "),
                ],
                true,
            ),
        ];
        for (pairs, expected) in cases {
            let cfg = home_config_from(pairs)?;
            assert_eq!(cfg.enable_google_tag_manager, expected, "{pairs:?}");
        }
        Ok(())
    }

    #[test]
    fn malformed_proxy_hops_and_hsts_max_age_keep_the_defaults(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for hops in ["-1", "two", "1.5"] {
            let cfg = home_config_from(&[("TRUSTED_PROXY_HOPS", hops)])?;
            assert_eq!(
                cfg.trusted_proxy_hops, DEFAULT_TRUSTED_PROXY_HOPS,
                "{hops:?}"
            );
        }
        // Plain digits only, as `parseHstsMaxAgeSeconds` reads it: a typo never turns HSTS off.
        for max_age in ["+600", "1e3", "-1", "6 00", "99999999999999999999999"] {
            let cfg = home_config_from(&[("HSTS_MAX_AGE_SECONDS", max_age)])?;
            assert_eq!(
                cfg.hsts_max_age_seconds, DEFAULT_HSTS_MAX_AGE_SECONDS,
                "{max_age:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn background_jobs_run_while_serving_and_stop_with_the_server(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A GitHub API that records what it is asked and is always unavailable.
        let (asked_tx, mut asked_rx) = tokio::sync::mpsc::unbounded_channel::<String>();
        let github = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let asked_tx = asked_tx.clone();
            async move {
                let _ = asked_tx.send(uri.path().to_string());
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            }
        });
        let github_listener = TcpListener::bind("127.0.0.1:0").await?;
        let github_api_base = format!("http://{}", github_listener.local_addr()?);
        let github_server = tokio::spawn(axum::serve(github_listener, github).into_future());

        let mut app_config = AppConfig::from_env(
            &EnvSource::from_pairs([("BIND_HOST", "127.0.0.1")]),
            Some(AppRole::Home),
            None,
        )?;
        app_config.port = 0;
        let home_config = HomeServerConfig {
            blog_root: std::env::temp_dir()
                .join(format!("oneuptime-home-no-blog-{}", std::process::id())),
            ..HomeServerConfig::default()
        };
        let jobs_config = HomeJobsConfig {
            enabled: true,
            blog_sync_interval: Duration::from_secs(3600),
            github_refresh_interval: Duration::from_secs(3600),
            github_api_base,
        };
        let runtime = RuntimeState::new("home", "OneUptime", "18.7.0", "dev");
        let gate = runtime.gate().clone();
        let shutdown = Arc::new(ShutdownController::new());
        let server = tokio::spawn({
            let shutdown = shutdown.clone();
            async move {
                serve_home_with_shutdown(&app_config, home_config, jobs_config, runtime, shutdown)
                    .await
            }
        });

        let asked = tokio::time::timeout(Duration::from_secs(10), asked_rx.recv())
            .await?
            .ok_or("the GitHub fake stopped")?;
        assert!(asked.starts_with("/repos/oneuptime/oneuptime"), "{asked}");

        // Serving returns only once both jobs have stopped too.
        shutdown.trigger(&gate);
        let stopped = tokio::time::timeout(Duration::from_secs(10), server).await???;
        assert!(stopped.starts_with("stopped 127.0.0.1:"), "{stopped}");
        github_server.abort();
        Ok(())
    }

    #[test]
    fn ipv6_server_app_hostname_preserves_explicit_port_or_appends_app_port(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let with_port =
            home_config_from(&[("SERVER_APP_HOSTNAME", "[::1]:4005"), ("APP_PORT", "3002")])?;
        assert_eq!(
            with_port.notification_email_url,
            "http://[::1]:4005/api/notification/email/send"
        );

        let without_port =
            home_config_from(&[("SERVER_APP_HOSTNAME", "[::1]"), ("APP_PORT", "3009")])?;
        assert_eq!(
            without_port.notification_email_url,
            "http://[::1]:3009/api/notification/email/send"
        );
        Ok(())
    }
}
