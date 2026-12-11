//! Standalone `oneuptime-home` binary serving `oneuptime.com` (Phase 1).

use clap::Parser;
use ou_config::{AppConfig, AppRole, EnvSource};
use ou_home::{build_home_router, HomeServerConfig, HomeState};
use ou_runtime::{init_tracing, RuntimeState, ShutdownController, ShutdownSignal};
use std::path::PathBuf;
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
}

/// Builds `HomeServerConfig` from validated `AppConfig`, `EnvSource`, and CLI path overrides.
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

    HomeServerConfig {
        host,
        home_url,
        enable_google_tag_manager: enable_gtm,
        mcp_oauth_enabled: !disable_mcp_oauth,
        static_dir: cli
            .static_dir
            .clone()
            .or_else(|| env.get_non_empty("HOME_STATIC_DIR").map(PathBuf::from)),
        tailwind_dir: cli
            .tailwind_dir
            .clone()
            .or_else(|| env.get_non_empty("HOME_TAILWIND_DIR").map(PathBuf::from)),
        blog_root: cli
            .blog_dir
            .clone()
            .or_else(|| env.get_non_empty("BLOG_ROOT_PATH").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/usr/src/blog")),
        blog_history_root: env.get_non_empty("BLOG_HISTORY_PATH").map(PathBuf::from),
        install_script_path: env.get_non_empty("INSTALL_SCRIPT_PATH").map(PathBuf::from),
        compose_quickstart_path: env
            .get_non_empty("COMPOSE_QUICKSTART_PATH")
            .map(PathBuf::from),
        compose_seccomp_path: env.get_non_empty("COMPOSE_SECCOMP_PATH").map(PathBuf::from),
        reseller_inquiry_email: env.get_non_empty("RESELLER_INQUIRY_EMAIL"),
        notification_email_url: format!("http://{api_host}/api/notification/email/send"),
        cluster_key: env.get_non_empty("ONEUPTIME_SECRET"),
    }
}

/// Binds and serves `oneuptime-home` until `shutdown_signal` fires.
pub async fn serve_home_with_shutdown(
    app_config: &AppConfig,
    home_config: HomeServerConfig,
    runtime_state: RuntimeState,
    shutdown_signal: ShutdownSignal,
) -> Result<String, String> {
    let state = HomeState::new(home_config)?;
    let router = build_home_router(state, runtime_state.clone());
    let addr = format!("{}:{}", app_config.bind_host, app_config.port);
    let listener = TcpListener::bind(&addr)
        .await
        .map_err(|e| format!("failed to bind {addr}: {e}"))?;
    let local_addr = listener.local_addr().map_or(addr, |a| a.to_string());

    runtime_state.gate().open();
    tracing::info!(%local_addr, "oneuptime-home listening");

    let _ = axum::serve(listener, router)
        .with_graceful_shutdown(shutdown_signal.wait())
        .await;
    Ok(format!("stopped {local_addr}"))
}

/// Runs `oneuptime-home` CLI with a caller-supplied `ShutdownController`.
pub async fn run_home_cli_with_shutdown<I, T>(
    args: I,
    env: &mut EnvSource,
    shutdown: Arc<ShutdownController>,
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
    let commit = env
        .get_non_empty("GIT_SHA")
        .unwrap_or_else(|| "dev".to_string());
    let runtime = RuntimeState::new(
        "home",
        config.product_name.clone(),
        env!("CARGO_PKG_VERSION"),
        commit,
    );
    serve_home_with_shutdown(&config, home_cfg, runtime, shutdown.subscribe()).await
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
    match run_home_cli_with_shutdown(std::env::args_os(), &mut env, shutdown).await {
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
        )
        .await?;
        assert!(out.contains("\"role\":\"home\""));
        assert!(out.contains("\"port\":1444"));

        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--port", "0"],
            &mut env,
            shutdown.clone()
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
            shutdown.clone()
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
        let ctrl = ShutdownController::new();
        let sig = ctrl.subscribe();
        let home_cfg = HomeServerConfig::default();
        let handle = tokio::spawn(async move {
            serve_home_with_shutdown(&live_cfg, home_cfg, runtime, sig).await
        });
        tokio::time::sleep(std::time::Duration::from_millis(30)).await;
        ctrl.trigger(&gate);
        let stopped = handle.await??;
        assert!(stopped.starts_with("stopped 127.0.0.1:"));

        // Missing *_FILE secret fails cleanly
        let mut bad_secret_env =
            EnvSource::from_pairs([("DATABASE_PASSWORD_FILE", "/nonexistent/secret.txt")]);
        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--check-config"],
            &mut bad_secret_env,
            shutdown.clone()
        )
        .await
        .is_err());

        // Invalid bind address returns error cleanly
        let mut bad_env = EnvSource::from_pairs([("BIND_HOST", "256.256.256.256")]);
        assert!(run_home_cli_with_shutdown(
            ["oneuptime-home", "--port", "1444"],
            &mut bad_env,
            shutdown
        )
        .await
        .is_err());
        Ok(())
    }
}
