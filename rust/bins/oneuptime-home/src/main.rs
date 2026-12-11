//! Standalone `oneuptime-home` binary serving `oneuptime.com` (Phase 1).

use clap::Parser;
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_home::{
    build_home_router, spawn_home_background_jobs, HomeJobsConfig, HomeServerConfig, HomeState,
    DEFAULT_HSTS_MAX_AGE_SECONDS, DEFAULT_TRUSTED_PROXY_HOPS,
};
use ou_runtime::{init_tracing, RuntimeState, ShutdownController, ShutdownSignal};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use tokio::net::TcpListener;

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
/// auto-discovering standard container paths (`/usr/src/...`) when present on disk.
pub fn build_home_config(
    app_config: &AppConfig,
    env: &EnvSource,
    cli: &HomeCli,
) -> HomeServerConfig {
    let host = app_config.host.clone();
    let home_url = format!("{}://{host}", app_config.http_protocol);
    let mut warnings = Vec::new();
    let enable_gtm = env.parse_bool("GOOGLE_TAG_MANAGER_ENABLED", false, false, &mut warnings);
    let disable_mcp_oauth = env.parse_bool("DISABLE_MCP_OAUTH", false, false, &mut warnings);
    let api_host = env
        .get_non_empty("APP_API_HOSTNAME")
        .unwrap_or_else(|| "app:3002".to_string());

    let blog_root = cli
        .blog_dir
        .clone()
        .or_else(|| env.get_non_empty("BLOG_ROOT_PATH").map(PathBuf::from))
        .unwrap_or_else(|| PathBuf::from("/usr/src/blog"));

    let trusted_proxy_hops = env
        .get_non_empty("TRUSTED_PROXY_HOPS")
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .unwrap_or(DEFAULT_TRUSTED_PROXY_HOPS);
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
            &["/usr/src/Common/Server/Static/Vendor"],
        ),
        brand_assets_dir: resolve_opt_dir(
            None,
            env,
            "BRAND_ASSETS_DIR",
            &["/usr/src/Common/Server/Static/Brand"],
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

/// Builds `HomeJobsConfig` from environment and CLI flags.
pub fn build_jobs_config(env: &EnvSource, cli: &HomeCli) -> HomeJobsConfig {
    let mut warnings = Vec::new();
    let is_dev = env.parse_bool("IS_DEVELOPMENT", false, false, &mut warnings);
    let disabled = cli.disable_background_jobs
        || env.parse_bool("HOME_DISABLE_BACKGROUND_JOBS", false, false, &mut warnings);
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
    let addr = format!("{}:{}", app_config.bind_host, app_config.port);
    let listener = TcpListener::bind(&addr)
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

/// Installs OS `SIGINT` / `SIGTERM` handlers forwarding into `shutdown` + `gate`.
fn spawn_os_signal_handler(shutdown: Arc<ShutdownController>, gate: ou_runtime::StartupGate) {
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            let mut sigterm = signal(SignalKind::terminate()).ok();
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {
                    tracing::info!("received SIGINT; draining oneuptime-home");
                }
                _ = async {
                    if let Some(ref mut s) = sigterm {
                        let _ = s.recv().await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    tracing::info!("received SIGTERM; draining oneuptime-home");
                }
            }
        }
        #[cfg(not(unix))]
        {
            let _ = tokio::signal::ctrl_c().await;
        }
        shutdown.trigger(&gate);
    });
}

/// Runs `oneuptime-home` CLI with a caller-supplied `ShutdownController`.
pub async fn run_home_cli_with_shutdown<I, T>(
    args: I,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
    install_signals: bool,
) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<std::ffi::OsString> + Clone,
{
    let cli = HomeCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let _ = format!("{cli:?}");
    if let Some(ref env_file) = cli.env_file {
        env.load_dotenv_file(env_file).map_err(|e| e.to_string())?;
    }
    env.expand_secret_files().map_err(|e| e.to_string())?;

    let config =
        AppConfig::from_env(env, Some(AppRole::Home), cli.port).map_err(|e| e.to_string())?;
    init_tracing(config.json_logs);
    if cli.check_config {
        return Ok(serde_json::to_string(&config).unwrap_or_default());
    }

    let home_cfg = build_home_config(&config, env, &cli);
    let jobs_cfg = build_jobs_config(env, &cli);
    let commit = env
        .get_non_empty("GIT_SHA")
        .unwrap_or_else(|| "dev".to_string());
    let runtime = RuntimeState::new(
        "home",
        config.product_name.clone(),
        env!("CARGO_PKG_VERSION"),
        commit,
    );
    if install_signals {
        spawn_os_signal_handler(shutdown.clone(), runtime.gate().clone());
    }
    let _ = Path::new(&home_cfg.blog_root);
    serve_home_with_shutdown(&config, home_cfg, jobs_cfg, runtime, shutdown).await
}

#[tokio::main]
async fn main() -> ExitCode {
    let mut env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };
    let shutdown = Arc::new(ShutdownController::new());
    match run_home_cli_with_shutdown(std::env::args_os(), &mut env, shutdown, true).await {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn home_cli_check_config_and_live_serve_shutdown(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut env = EnvSource::new();
        let shutdown = Arc::new(ShutdownController::new());
        let out = run_home_cli_with_shutdown(
            ["oneuptime-home", "--check-config"],
            &mut env,
            shutdown.clone(),
            false,
        )
        .await?;
        assert!(out.contains("\"role\":\"home\""));
        assert!(out.contains("\"port\":1444"));

        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--port", "0"],
            &mut env,
            shutdown.clone(),
            false,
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
            false,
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
        let stopped = handle.await??;
        assert!(stopped.starts_with("stopped 127.0.0.1:"));

        // Jobs config parsing (dev vs disabled)
        let cli_disabled =
            HomeCli::try_parse_from(["oneuptime-home", "--disable-background-jobs"])?;
        assert!(!build_jobs_config(&env, &cli_disabled).enabled);
        let dev_env = EnvSource::from_pairs([("IS_DEVELOPMENT", "true")]);
        let cli_default = HomeCli::try_parse_from(["oneuptime-home"])?;
        assert!(build_jobs_config(&dev_env, &cli_default).enabled);

        // Missing *_FILE secret fails cleanly
        let mut bad_secret_env =
            EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", "/nonexistent/secret.txt")]);
        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--check-config"],
            &mut bad_secret_env,
            shutdown.clone(),
            false,
        )
        .await
        .is_err());

        // Invalid bind address returns error cleanly
        let mut bad_env = EnvSource::from_pairs([("BIND_HOST", "256.256.256.256")]);
        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--port", "1444"],
            &mut bad_env,
            shutdown,
            false,
        )
        .await
        .is_err());
        Ok(())
    }
}
