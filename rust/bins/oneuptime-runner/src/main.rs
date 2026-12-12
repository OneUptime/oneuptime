//! Production OneUptime Runner binary (`oneuptime-runner`), wired cleanly to
//! `ou_runbook::runner_runtime` and `ou_runbook::code_agent`.

use clap::Parser;
use ou_config::EnvSource;
use ou_runbook::{RunnerConfig, RunnerRuntime, RunnerSandboxDriver, SandboxRuntimeMode};
use serde_json::json;
use std::ffi::OsString;
use std::process::ExitCode;
use tokio::sync::watch;

/// CLI flags for `oneuptime-runner`.
#[derive(Debug, Parser)]
#[command(
    name = "oneuptime-runner",
    version,
    about = "OneUptime Runbook, AI Command & Code-Fix Runner"
)]
pub struct RunnerCli {
    /// Print runner identity and configuration summary as JSON and exit.
    #[arg(long)]
    pub check_config: bool,

    /// Verify sandbox runtime availability and posture, then exit.
    #[arg(long)]
    pub verify_sandbox: bool,

    /// Override `ONEUPTIME_URL`.
    #[arg(long)]
    pub url: Option<String>,

    /// Override `PORT` for `/metrics` and `/health`.
    #[arg(long)]
    pub port: Option<u16>,

    /// Override `ONEUPTIME_RUNNER_CONCURRENCY`.
    #[arg(long)]
    pub concurrency: Option<usize>,

    /// Override `ONEUPTIME_RUNNER_SANDBOX_MODE` (`host|docker|podman|gvisor|kata`).
    #[arg(long)]
    pub sandbox_mode: Option<String>,
}

/// Applies CLI flag overrides on top of environment-loaded `RunnerConfig`.
pub fn build_config_from_cli(cli: &RunnerCli, env: &EnvSource) -> Result<RunnerConfig, String> {
    let mut cfg = RunnerConfig::from_env(env).map_err(|e| e.to_string())?;
    if let Some(ref url) = cli.url {
        cfg.oneuptime_url = url.clone();
    }
    if let Some(port) = cli.port {
        cfg.metrics_port = port;
    }
    if let Some(conc) = cli.concurrency {
        cfg.concurrency = conc.max(1);
    }
    if let Some(ref mode_str) = cli.sandbox_mode {
        cfg.sandbox_mode = SandboxRuntimeMode::parse(mode_str).ok_or_else(|| {
            format!("invalid --sandbox-mode `{mode_str}` (expected host|docker|podman|gvisor|kata)")
        })?;
    }
    Ok(cfg)
}

/// Formats `--check-config` JSON output.
pub fn format_config_summary(cli: &RunnerCli, cfg: &RunnerConfig) -> String {
    json!({
        "binary": "oneuptime-runner",
        "version": env!("CARGO_PKG_VERSION"),
        "checkConfig": cli.check_config,
        "oneuptimeUrl": cfg.oneuptime_url,
        "concurrency": cfg.concurrency,
        "metricsPort": cfg.metrics_port,
        "sandboxMode": cfg.sandbox_mode,
        "isGlobalRunner": cfg.is_global_runner,
        "isKubernetesAgentMode": cfg.is_kubernetes_agent_mode,
        "takesCodeFixes": cfg.takes_code_fixes(),
        "mcpStdioAllowlistCount": cfg.mcp_stdio_allowlist.len(),
    })
    .to_string()
}

/// Executes `oneuptime-runner` CLI asynchronously with a caller-supplied shutdown channel.
pub async fn run_runner_cli_async<I, T>(
    args: I,
    env: &EnvSource,
    shutdown_rx: watch::Receiver<bool>,
) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let cli = RunnerCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let cfg = build_config_from_cli(&cli, env)?;

    if cli.check_config {
        return Ok(format_config_summary(&cli, &cfg));
    }

    if cli.verify_sandbox {
        let driver = RunnerSandboxDriver::new(cfg.sandbox_config());
        let info = driver.verify().await.map_err(|e| e.to_string())?;
        return Ok(json!({
            "binary": "oneuptime-runner",
            "sandboxVerified": true,
            "sandboxMode": cfg.sandbox_mode,
            "runtimeInfo": info,
        })
        .to_string());
    }

    // Verify sandbox posture fail-closed on startup before connecting to OneUptime.
    let driver = RunnerSandboxDriver::new(cfg.sandbox_config());
    driver.verify().await.map_err(|e| e.to_string())?;

    let runtime = RunnerRuntime::from_config(cfg).map_err(|e| e.to_string())?;
    runtime
        .run_until(shutdown_rx)
        .await
        .map_err(|e| e.to_string())?;
    Ok(json!({
        "binary": "oneuptime-runner",
        "status": "disconnected",
    })
    .to_string())
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = tx.send(true);
    });

    match run_runner_cli_async(std::env::args_os(), &env, rx).await {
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
    async fn runner_cli_check_config_and_verify_sandbox() -> Result<(), Box<dyn std::error::Error>>
    {
        let (_tx, rx) = watch::channel(false);
        let out = run_runner_cli_async(
            [
                "oneuptime-runner",
                "--check-config",
                "--url",
                "https://oneuptime.example",
                "--port",
                "3999",
                "--concurrency",
                "4",
                "--sandbox-mode",
                "docker",
            ],
            &EnvSource::new(),
            rx.clone(),
        )
        .await?;
        let parsed: serde_json::Value = serde_json::from_str(&out)?;
        assert_eq!(parsed["binary"], "oneuptime-runner");
        assert_eq!(parsed["oneuptimeUrl"], "https://oneuptime.example");
        assert_eq!(parsed["metricsPort"], 3999);
        assert_eq!(parsed["concurrency"], 4);
        assert_eq!(parsed["sandboxMode"], "docker");

        // Self-hosted project runner host sandbox verifies cleanly.
        let verify_out = run_runner_cli_async(
            ["oneuptime-runner", "--verify-sandbox"],
            &EnvSource::new(),
            rx.clone(),
        )
        .await?;
        assert!(verify_out.contains("\"sandboxVerified\":true"));

        // Global Runner hard-refuses host sandbox on --verify-sandbox.
        let mut global_env = EnvSource::new();
        global_env.set("ONEUPTIME_RUNNER_IS_GLOBAL", "true");
        let global_err = run_runner_cli_async(
            ["oneuptime-runner", "--verify-sandbox"],
            &global_env,
            rx.clone(),
        )
        .await;
        assert!(global_err.is_err());

        // Invalid sandbox mode fails cleanly.
        let bad_mode = run_runner_cli_async(
            [
                "oneuptime-runner",
                "--check-config",
                "--sandbox-mode",
                "bogus",
            ],
            &EnvSource::new(),
            rx.clone(),
        )
        .await;
        assert!(bad_mode.is_err());

        // Starting without ONEUPTIME_RUNNER_ID fails cleanly.
        let missing_id = run_runner_cli_async(["oneuptime-runner"], &EnvSource::new(), rx).await;
        assert!(missing_id.is_err());

        Ok(())
    }

    #[tokio::test]
    async fn runner_cli_starts_and_disconnects_cleanly() -> Result<(), Box<dyn std::error::Error>> {
        let mut env = EnvSource::new();
        env.set("ONEUPTIME_URL", "http://127.0.0.1:9");
        env.set(
            "ONEUPTIME_RUNNER_ID",
            "11111111-1111-1111-1111-111111111111",
        );
        env.set("ONEUPTIME_RUNNER_KEY", "test-key-12345678");
        env.set("PORT", "0");

        let (tx, rx) = watch::channel(false);
        let _ = tx.send(true);
        let out = run_runner_cli_async(["oneuptime-runner"], &env, rx.clone()).await?;
        assert!(out.contains("disconnected"));

        // Occupied port surfaces metrics bind error cleanly.
        let occupied = tokio::net::TcpListener::bind("0.0.0.0:0").await?;
        let port = occupied.local_addr()?.port();
        env.set("PORT", port.to_string());
        let bind_err = run_runner_cli_async(["oneuptime-runner"], &env, rx).await;
        assert!(bind_err.is_err());
        drop(occupied);
        Ok(())
    }
}
