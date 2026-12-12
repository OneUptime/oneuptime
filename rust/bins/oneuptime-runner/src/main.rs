//! Production OneUptime Runner binary (`oneuptime-runner`), wired cleanly to
//! `ou_runbook::runner_runtime` and `ou_runbook::code_agent`.

use clap::Parser;
use ou_config::EnvSource;
use ou_runbook::{RunnerConfig, RunnerRuntime, RunnerSandboxDriver, SandboxRuntimeMode};
use serde_json::json;
use std::ffi::OsString;
use std::future::Future;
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
    run_runner_cli(cli, env, shutdown_rx).await
}

async fn run_runner_cli(
    cli: RunnerCli,
    env: &EnvSource,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<String, String> {
    let cfg = build_config_from_cli(&cli, env)?;

    if cli.check_config {
        return Ok(format_config_summary(&cli, &cfg));
    }

    // The sandbox posture is verified fail-closed before connecting to OneUptime. A signal
    // while that runs stops the runner there: it has not connected, so there is nothing to
    // sign off from.
    let driver = RunnerSandboxDriver::new(cfg.sandbox_config());
    let Some(verified) = unless_signalled(&mut shutdown_rx, driver.verify()).await else {
        return if cli.verify_sandbox {
            Err("stopped by a signal before the sandbox check finished".to_string())
        } else {
            Ok(json!({ "binary": "oneuptime-runner", "status": "stopped" }).to_string())
        };
    };
    let info = verified.map_err(|e| e.to_string())?;

    if cli.verify_sandbox {
        return Ok(json!({
            "binary": "oneuptime-runner",
            "sandboxVerified": true,
            "sandboxMode": cfg.sandbox_mode,
            "runtimeInfo": info,
        })
        .to_string());
    }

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

/// Runs `work` to completion unless a signal asks the runner to stop first. A signal that
/// has already arrived wins without `work` being started.
async fn unless_signalled<T>(
    shutdown_rx: &mut watch::Receiver<bool>,
    work: impl Future<Output = T>,
) -> Option<T> {
    tokio::select! {
        biased;
        _ = shutdown_rx.wait_for(|stop| *stop) => None,
        done = work => Some(done),
    }
}

/// Asks the runner to sign off on `SIGINT` (Ctrl-C) or `SIGTERM` (`docker stop`, a Kubernetes
/// rolling restart), as `packages/Runner/Index.ts` does. A second signal while it signs off
/// exits at once with status 1, as `GracefulShutdown` does. Both handlers are registered
/// before this returns.
#[cfg(unix)]
fn shutdown_on_signals() -> Result<watch::Receiver<bool>, String> {
    use tokio::signal::unix::{signal, Signal, SignalKind};
    const CANNOT_LISTEN: &str = "cannot listen for SIGINT/SIGTERM";
    async fn next(interrupt: &mut Signal, terminate: &mut Signal) -> &'static str {
        tokio::select! {
            _ = interrupt.recv() => "SIGINT",
            _ = terminate.recv() => "SIGTERM",
        }
    }
    let mut interrupt = signal(SignalKind::interrupt()).ok().ok_or(CANNOT_LISTEN)?;
    let mut terminate = signal(SignalKind::terminate()).ok().ok_or(CANNOT_LISTEN)?;
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        let first = next(&mut interrupt, &mut terminate).await;
        tracing::info!("received {first}; signing the runner off");
        let _ = tx.send(true);
        let second = next(&mut interrupt, &mut terminate).await;
        tracing::warn!("received {second} while already shutting down; forcing exit");
        std::process::exit(1);
    });
    Ok(rx)
}

/// Asks the runner to sign off on Ctrl-C; a second Ctrl-C exits at once with status 1.
#[cfg(not(unix))]
fn shutdown_on_signals() -> Result<watch::Receiver<bool>, String> {
    let (tx, rx) = watch::channel(false);
    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        let _ = tx.send(true);
        let _ = tokio::signal::ctrl_c().await;
        std::process::exit(1);
    });
    Ok(rx)
}

/// Reads the process environment (expanding `*_FILE` secrets) and starts listening for the
/// signals that end the runner.
fn start() -> Result<(EnvSource, watch::Receiver<bool>), String> {
    let env = EnvSource::from_process_env().map_err(|e| e.to_string())?;
    Ok((env, shutdown_on_signals()?))
}

#[tokio::main]
async fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init();

    let (env, rx) = match start() {
        Ok(started) => started,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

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

    /// A OneUptime that answers the sign-off and refuses everything else, and the paths it was
    /// called on, in order.
    async fn fake_oneuptime(
    ) -> Result<(String, tokio::sync::mpsc::UnboundedReceiver<String>), Box<dyn std::error::Error>>
    {
        use axum::http::{StatusCode, Uri};
        use std::future::IntoFuture;
        let (calls_tx, calls) = tokio::sync::mpsc::unbounded_channel::<String>();
        let app = axum::Router::new().fallback(move |uri: Uri| {
            let calls_tx = calls_tx.clone();
            async move {
                let signing_off = uri.path() == "/runner-ingest/disconnect";
                let _ = calls_tx.send(uri.path().to_string());
                if signing_off {
                    StatusCode::OK
                } else {
                    StatusCode::SERVICE_UNAVAILABLE
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok((url, calls))
    }

    fn runner_env(oneuptime_url: &str, port: &str) -> EnvSource {
        EnvSource::from_pairs([
            ("ONEUPTIME_URL", oneuptime_url),
            (
                "ONEUPTIME_RUNNER_ID",
                "11111111-1111-1111-1111-111111111111",
            ),
            ("ONEUPTIME_RUNNER_KEY", "test-key-12345678"),
            ("PORT", port),
        ])
    }

    #[tokio::test]
    async fn a_running_runner_signs_off_when_asked_to_stop(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (url, mut calls) = fake_oneuptime().await?;
        let env = runner_env(&url, "0");
        let (tx, rx) = watch::channel(false);
        // Stop once the runner is talking to OneUptime.
        let stop_once_connected = async {
            let first = calls.recv().await;
            let _ = tx.send(true);
            first
        };
        let (out, first) = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            tokio::join!(
                run_runner_cli_async(["oneuptime-runner"], &env, rx),
                stop_once_connected
            )
        })
        .await?;
        assert!(first
            .ok_or("no call reached OneUptime")?
            .starts_with("/runner-ingest/"));
        assert_eq!(
            out?,
            r#"{"binary":"oneuptime-runner","status":"disconnected"}"#
        );
        let mut later = Vec::new();
        while let Ok(call) = calls.try_recv() {
            later.push(call);
        }
        assert!(
            later.iter().any(|call| call == "/runner-ingest/disconnect"),
            "{later:?}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_metrics_port_in_use_stops_the_runner() -> Result<(), Box<dyn std::error::Error>> {
        let occupied = tokio::net::TcpListener::bind("0.0.0.0:0").await?;
        let port = occupied.local_addr()?.port().to_string();
        let (_tx, rx) = watch::channel(false);
        let env = runner_env("http://127.0.0.1:9", &port);
        let err = run_runner_cli_async(["oneuptime-runner"], &env, rx)
            .await
            .err()
            .ok_or("the runner started on a port in use")?;
        assert!(err.contains(&format!("0.0.0.0:{port}")), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn a_signal_before_the_sandbox_is_verified_stops_the_runner_unconnected(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (url, mut calls) = fake_oneuptime().await?;
        let (_tx, rx) = watch::channel(true);
        let out = run_runner_cli_async(["oneuptime-runner"], &runner_env(&url, "0"), rx).await?;
        assert_eq!(out, r#"{"binary":"oneuptime-runner","status":"stopped"}"#);
        assert!(
            calls.try_recv().is_err(),
            "the stopped runner called OneUptime"
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_signal_before_the_sandbox_is_verified_gives_no_verdict(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(true);
        let err = run_runner_cli_async(
            ["oneuptime-runner", "--verify-sandbox"],
            &EnvSource::new(),
            rx,
        )
        .await
        .err()
        .ok_or("the sandbox check ran after a signal")?;
        assert_eq!(err, "stopped by a signal before the sandbox check finished");
        Ok(())
    }

    #[tokio::test]
    async fn an_unparseable_oneuptime_url_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(false);
        let env = EnvSource::from_pairs([("ONEUPTIME_URL", "not a url")]);
        let err = run_runner_cli_async(["oneuptime-runner", "--check-config"], &env, rx)
            .await
            .err()
            .ok_or("expected a configuration error")?;
        assert!(err.contains("invalid ONEUPTIME_URL `not a url`"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn a_global_runner_refuses_to_start_on_the_host_sandbox(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(false);
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_RUNNER_IS_GLOBAL", "true"),
            (
                "ONEUPTIME_RUNNER_ID",
                "11111111-1111-1111-1111-111111111111",
            ),
            ("ONEUPTIME_RUNNER_KEY", "test-key-12345678"),
            ("ONEUPTIME_URL", "http://127.0.0.1:9"),
        ]);
        let err = run_runner_cli_async(["oneuptime-runner"], &env, rx)
            .await
            .err()
            .ok_or("a global runner started on the host sandbox")?;
        assert!(
            err.contains("un-sandboxed host command execution is not permitted on a Global Runner"),
            "{err}"
        );
        Ok(())
    }
}
