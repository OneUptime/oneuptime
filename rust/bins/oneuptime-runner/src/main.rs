//! Production OneUptime Runner binary (`oneuptime-runner`), wired cleanly to
//! `ou_runbook::runner_runtime` and `ou_runbook::code_agent`.

use clap::error::ErrorKind;
use clap::Parser;
use ou_config::EnvSource;
use ou_runbook::{
    RunnerConfig, RunnerRuntime, RunnerSandboxConfig, SandboxRuntimeMode, SandboxVerification,
};
use ou_runtime::log_level::level_name;
use ou_runtime::own_telemetry::OwnTelemetryCollector;
use ou_runtime::printing::{self, print_last};
use ou_runtime::{init_tracing_with_collector, LogOutput, LogStream};
use serde_json::json;
use std::ffi::OsString;
use std::future::Future;
use std::process::ExitCode;
use std::time::Duration;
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
        "otlpTelemetryEnabled": cfg.otlp_telemetry_enabled(),
        "otlpExportSignals": {
            "traces": cfg.otlp_export_traces,
            "metrics": cfg.otlp_export_metrics,
            "logs": cfg.otlp_export_logs,
        },
        "prometheusPort": cfg.prometheus_port,
        "profilingEnabled": cfg.profiling.enabled,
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
    let cli = match RunnerCli::try_parse_from(args) {
        Ok(cli) => cli,
        // What `--help` and `--version` ask for is an answer, not a failure.
        Err(asked)
            if matches!(
                asked.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion
            ) =>
        {
            return Ok(asked.to_string().trim_end().to_string());
        }
        Err(refused) => return Err(refused.to_string()),
    };
    run_runner_cli(cli, env, shutdown_rx).await
}

/// Says whether the commands of code fixes can be kept apart, where they have to be. A Runner
/// without the sandbox for them goes on: its runbooks and its other commands need none.
fn say_where_code_fixes_run(sandbox: &RunnerSandboxConfig, found: &SandboxVerification) {
    if found.is_isolated {
        tracing::info!(
            mode = ?found.mode,
            engine = found.engine_binary,
            engine_version = found.engine_version,
            runtime = found.oci_runtime,
            image = %sandbox.image,
            "The commands of code fixes run in containers of their own"
        );
    } else if !found.verified {
        tracing::warn!(
            "The commands of code fixes cannot be kept apart on this Runner: {} None of them runs \
             until that is put right and the Runner is started again. Its runbooks and other \
             commands go on.",
            found.reason.as_deref().unwrap_or_default()
        );
    }
    if let Some(to_do) = sandbox.unused_network() {
        tracing::warn!("{to_do}");
    }
}

async fn run_runner_cli(
    cli: RunnerCli,
    env: &EnvSource,
    mut shutdown_rx: watch::Receiver<bool>,
) -> Result<String, String> {
    let mut cfg = build_config_from_cli(&cli, env)?;
    let telemetry_collector = if cfg.otlp_export_logs || cfg.otlp_export_traces {
        let collector = OwnTelemetryCollector::new();
        collector.set_traces_sampler(cfg.otlp_traces_sampler);
        collector.configure(
            cfg.otlp_export_logs,
            cfg.otlp_export_traces,
            false,
            cfg.otlp_traces_sample_ratio,
        );
        Some(collector)
    } else {
        None
    };
    if !(cli.check_config || cli.verify_sandbox) {
        // What runs on does not wait for whoever reads its log.
        printing::start_thread();
    }
    init_logging(&cfg, telemetry_collector.as_ref());
    ou_http_kit::warn_if_nothing_is_checked();
    // What Node's Runner warns of in its settings as it starts.
    for warning in &cfg.warnings {
        tracing::warn!("{warning}");
    }

    if cli.check_config {
        return Ok(format_config_summary(&cli, &cfg));
    }

    // The sandbox for the commands of code fixes is asked for before connecting to OneUptime.
    // A signal while that runs stops the runner there: it has not connected, so there is
    // nothing to sign off from.
    let driver = cfg.sandbox_driver(cfg.is_global_runner);
    let Some(found) = unless_signalled(&mut shutdown_rx, driver.verify()).await else {
        return if cli.verify_sandbox {
            Err("stopped by a signal before the sandbox check finished".to_string())
        } else {
            Ok(json!({ "binary": "oneuptime-runner", "status": "stopped" }).to_string())
        };
    };
    if cli.verify_sandbox {
        if !found.verified {
            return Err(found.reason.unwrap_or_default());
        }
        return Ok(json!({
            "binary": "oneuptime-runner",
            "sandboxVerified": true,
            "sandboxMode": cfg.sandbox_mode,
            "runtimeInfo": found.engine_version.or(found.reason),
        })
        .to_string());
    }
    say_where_code_fixes_run(driver.config(), &found);
    cfg.sandbox_verification = Some(found);

    if cfg.otlp_telemetry_enabled() {
        tracing::info!(
            endpoint = cfg.otlp_endpoint.as_deref().unwrap_or(""),
            service_name = %cfg.otlp_service_name,
            "Runner OTLP self-telemetry export enabled"
        );
    }

    // Once asked to stop, the runner has GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS to sign off, or
    // is forced out, as Node's GracefulShutdown forces it: a sign-off OneUptime does not answer
    // would otherwise hold it until the platform kills it.
    let deadline = Duration::from_millis(cfg.shutdown_overall_timeout_ms);
    let mut runtime = RunnerRuntime::from_config(cfg).map_err(|e| e.to_string())?;
    if let Some(collector) = telemetry_collector {
        runtime = runtime.with_telemetry_collector(collector);
    }
    let mut stopping = shutdown_rx.clone();
    let overdue = async move {
        let _ = stopping.wait_for(|stop| *stop).await;
        tokio::time::sleep(deadline).await;
    };
    tokio::select! {
        ran = runtime.run_until(shutdown_rx) => ran.map_err(|e| e.to_string())?,
        () = overdue => {
            return Err(format!(
                "GracefulShutdown: exceeded {}ms overall deadline. Forcing exit.",
                deadline.as_millis()
            ));
        }
    }
    Ok(json!({
        "binary": "oneuptime-runner",
        "status": "disconnected",
    })
    .to_string())
}

/// Logs from here on at `LOG_LEVEL`, as text or as JSON lines (`LOG_FORMAT`), on standard
/// output, as Node's Runner logs. Once per process: a later call changes nothing.
/// Sets up the Runner's logs at `LOG_LEVEL`, on standard output, through the switch a
/// raise for the global Runner changes while it lasts (#12835).
fn init_logging(cfg: &RunnerConfig, collector: Option<&OwnTelemetryCollector>) {
    let directives = level_name(cfg.log_level_filter()).to_ascii_lowercase();
    let output = LogOutput {
        service: "runner",
        json: cfg.json_logs,
        stream: LogStream::Stdout,
    };
    init_tracing_with_collector(output, &directives, collector);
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
        printing::exit(1);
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
        printing::exit(1);
    });
    Ok(rx)
}

/// Reads the process environment (expanding `*_FILE` secrets) and starts listening for the
/// signals that end the runner.
fn start() -> Result<(EnvSource, watch::Receiver<bool>), String> {
    let env = EnvSource::from_process_env().map_err(|e| e.to_string())?;
    Ok((env, shutdown_on_signals()?))
}

fn main() -> ExitCode {
    ou_runtime::start_program();
    // A global Runner's JavaScript step, in a process of its own: it reads none of the Runner's
    // settings, and answers on its standard output alone.
    #[cfg(unix)]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new(
            ou_runbook::js_step_process::RUN_JAVASCRIPT_STEP_FLAG,
        ))
    {
        return run_javascript_step();
    }
    match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime.block_on(run_runner()),
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

/// The step's process: a runtime with a clock and nothing else, for its process may open no
/// socket (its no-network filter refuses every one) and a runtime's I/O driver opens a socket
/// pair as it starts. Its HTTP goes through the Runner, on its standard streams.
#[cfg(unix)]
fn run_javascript_step() -> ExitCode {
    let runtime = match tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .build()
    {
        Ok(runtime) => runtime,
        Err(_) => return ExitCode::from(2),
    };
    let code = runtime.block_on(ou_runbook::js_step_process::run_step_process());
    ExitCode::from(u8::try_from(code).unwrap_or(2))
}

async fn run_runner() -> ExitCode {
    let (env, rx) = match start() {
        Ok(started) => started,
        Err(err) => {
            print_last(LogStream::Stderr, &err);
            return ExitCode::FAILURE;
        }
    };

    match run_runner_cli_async(std::env::args_os(), &env, rx).await {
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

    /// A port nothing listens on now, for a Runner's own server (`PORT`): Node's
    /// Runner reads `PORT=0` as no port and keeps its default, 3875.
    fn free_port() -> Result<String, Box<dyn std::error::Error>> {
        let listener = std::net::TcpListener::bind("0.0.0.0:0")?;
        let address = listener.local_addr()?;
        Ok(address.port().to_string())
    }

    /// A runner's settings, with `temp` its temporary directory: a runner empties its steps'
    /// directories there when it starts and stops.
    fn runner_env(oneuptime_url: &str, port: &str, temp: &tempfile::TempDir) -> EnvSource {
        EnvSource::from_pairs([
            ("ONEUPTIME_URL", oneuptime_url),
            (
                "ONEUPTIME_RUNNER_ID",
                "11111111-1111-1111-1111-111111111111",
            ),
            ("ONEUPTIME_RUNNER_KEY", "test-key-12345678"),
            ("PORT", port),
            ("TMPDIR", &temp.path().display().to_string()),
        ])
    }

    #[tokio::test]
    async fn a_running_runner_signs_off_when_asked_to_stop(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (url, mut calls) = fake_oneuptime().await?;
        let temp = tempfile::TempDir::new()?;
        let env = runner_env(&url, &free_port()?, &temp);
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
    async fn a_runner_that_cannot_sign_off_in_time_is_forced_out_at_the_deadline(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use std::future::IntoFuture;
        use tokio::io::AsyncWriteExt as _;
        // A OneUptime that refuses heartbeats and never answers the sign-off.
        let (calls_tx, mut calls) = tokio::sync::mpsc::unbounded_channel::<String>();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let calls_tx = calls_tx.clone();
            async move {
                let _ = calls_tx.send(uri.path().to_string());
                if uri.path() == "/runner-ingest/disconnect" {
                    std::future::pending::<()>().await;
                }
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(axum::serve(listener, app).into_future());
        let temp = tempfile::TempDir::new()?;
        let port = free_port()?;
        let mut env = runner_env(&url, &port, &temp);
        // Node's least: a smaller value is raised to it.
        env.set("GRACEFUL_SHUTDOWN_OVERALL_TIMEOUT_MS", "1000");
        let (tx, rx) = watch::channel(false);
        let stop_once_connected = async {
            let _ = calls.recv().await;
            // Half a request on the runner's own port, and a sign-off nobody
            // answers, which the runner waits 30 s for, as Node's does.
            let mut held = tokio::net::TcpStream::connect(format!("127.0.0.1:{port}")).await?;
            held.write_all(b"GET /metrics HTTP/1.1\r\nHost: runner\r\n")
                .await?;
            let _ = tx.send(true);
            Ok::<_, std::io::Error>((held, std::time::Instant::now()))
        };
        let (out, asked) = tokio::time::timeout(Duration::from_secs(25), async {
            tokio::join!(
                run_runner_cli_async(["oneuptime-runner"], &env, rx),
                stop_once_connected
            )
        })
        .await?;
        let (_held, asked) = asked?;
        // Node's words (GracefulShutdown.ts), 5 s after the stop.
        assert_eq!(
            out.err().as_deref(),
            Some("GracefulShutdown: exceeded 5000ms overall deadline. Forcing exit.")
        );
        assert!(
            asked.elapsed() < Duration::from_millis(8_000),
            "{:?}",
            asked.elapsed()
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_metrics_port_in_use_stops_the_runner() -> Result<(), Box<dyn std::error::Error>> {
        let occupied = tokio::net::TcpListener::bind("0.0.0.0:0").await?;
        let port = occupied.local_addr()?.port().to_string();
        let (_tx, rx) = watch::channel(false);
        let temp = tempfile::TempDir::new()?;
        let env = runner_env("http://127.0.0.1:9", &port, &temp);
        let err = run_runner_cli_async(["oneuptime-runner"], &env, rx)
            .await
            .err()
            .ok_or("the runner started on a port in use")?;
        assert!(err.contains(&format!("[::]:{port}")), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn a_signal_before_the_sandbox_is_verified_stops_the_runner_unconnected(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (url, mut calls) = fake_oneuptime().await?;
        let (_tx, rx) = watch::channel(true);
        let temp = tempfile::TempDir::new()?;
        let out = run_runner_cli_async(
            ["oneuptime-runner"],
            &runner_env(&url, &free_port()?, &temp),
            rx,
        )
        .await?;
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

    /// `--version` and `--help` answer, as a command does when asked them, and an unknown
    /// flag is still refused: the Runner image runs `oneuptime-runner --version` to check the
    /// binary it ships.
    #[tokio::test]
    async fn the_version_and_help_are_answers_and_an_unknown_flag_is_refused(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(false);
        let version = run_runner_cli_async(
            ["oneuptime-runner", "--version"],
            &EnvSource::new(),
            rx.clone(),
        )
        .await?;
        assert_eq!(
            version,
            format!("oneuptime-runner {}", env!("CARGO_PKG_VERSION"))
        );

        let help = run_runner_cli_async(
            ["oneuptime-runner", "--help"],
            &EnvSource::new(),
            rx.clone(),
        )
        .await?;
        assert!(help.contains("Usage: oneuptime-runner [OPTIONS]"), "{help}");
        assert!(help.contains("--check-config"), "{help}");

        let unknown = run_runner_cli_async(
            ["oneuptime-runner", "--no-such-flag"],
            &EnvSource::new(),
            rx,
        )
        .await
        .err()
        .ok_or("an unknown flag was taken")?;
        assert!(
            unknown.contains("unexpected argument '--no-such-flag'"),
            "{unknown}"
        );
        Ok(())
    }

    /// A setting the Runner cannot use is warned of, as Node's Runner warns of it, and the
    /// Runner goes on with its default.
    #[tokio::test]
    async fn a_setting_the_runner_cannot_use_is_warned_of_and_its_default_kept(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(false);
        let env = EnvSource::from_pairs([("ONEUPTIME_RUNNER_SANDBOX_MODE", "bogus")]);
        let out = run_runner_cli_async(["oneuptime-runner", "--check-config"], &env, rx).await?;
        let summary: serde_json::Value = serde_json::from_str(&out)?;
        assert_eq!(summary["sandboxMode"], "host");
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

    #[tokio::test]
    async fn otlp_self_telemetry_is_enabled_from_env_and_disabled_by_flag(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_tx, rx) = watch::channel(false);

        let default_out = run_runner_cli_async(
            ["oneuptime-runner", "--check-config"],
            &EnvSource::new(),
            rx.clone(),
        )
        .await?;
        let default_json: serde_json::Value = serde_json::from_str(&default_out)?;
        assert_eq!(default_json["otlpTelemetryEnabled"], false);

        let otlp_env = EnvSource::from_pairs([
            (
                "OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT",
                "http://127.0.0.1:4318",
            ),
            (
                "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
                "x-oneuptime-token=secret-otlp-token",
            ),
        ]);
        let enabled_out = run_runner_cli_async(
            ["oneuptime-runner", "--check-config"],
            &otlp_env,
            rx.clone(),
        )
        .await?;
        let enabled_json: serde_json::Value = serde_json::from_str(&enabled_out)?;
        assert_eq!(enabled_json["otlpTelemetryEnabled"], true);
        assert!(!enabled_out.contains("secret-otlp-token"));

        let std_otel_env = EnvSource::from_pairs([
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318"),
            ("DISABLE_TELEMETRY", "true"),
        ]);
        let disabled_out =
            run_runner_cli_async(["oneuptime-runner", "--check-config"], &std_otel_env, rx).await?;
        let disabled_json: serde_json::Value = serde_json::from_str(&disabled_out)?;
        assert_eq!(disabled_json["otlpTelemetryEnabled"], false);
        Ok(())
    }

    #[tokio::test]
    async fn legacy_kubernetes_agent_chart_config_registers_and_disconnects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (calls_tx, mut calls) = tokio::sync::mpsc::unbounded_channel::<String>();
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri| {
            let calls_tx = calls_tx.clone();
            async move {
                let path = uri.path().to_string();
                let _ = calls_tx.send(path.clone());
                if path == "/runner-ingest/register-kubernetes-agent" {
                    return (
                        axum::http::StatusCode::OK,
                        axum::Json(json!({
                            "runnerId": "22222222-2222-2222-2222-222222222222",
                            "runnerKey": "registered-k8s-runner-key-xyz",
                            "clusterId": "eks-legacy",
                            "isBoundToCluster": true,
                            "bindingState": "first_bind",
                            "capabilities": {
                                "canRunRunbooks": false,
                                "canRunCodeFixTasks": false,
                                "canRunAiCommands": true,
                            }
                        })),
                    );
                }
                (
                    axum::http::StatusCode::OK,
                    axum::Json(json!({ "status": "ok", "job": null })),
                )
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let temp = tempfile::TempDir::new()?;
        let port = free_port()?;
        let tmp_dir = temp.path().display().to_string();
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", url.as_str()),
            ("ONEUPTIME_KUBERNETES_CLUSTER_NAME", "eks-legacy"),
            ("ONEUPTIME_INGESTION_KEY", "legacy-ingest-token-123"),
            ("PORT", port.as_str()),
            ("TMPDIR", tmp_dir.as_str()),
        ]);
        let (tx, rx) = watch::channel(false);
        let stop_after_heartbeat = async {
            let mut saw_register = false;
            let mut saw_heartbeat = false;
            while let Some(path) = calls.recv().await {
                if path == "/runner-ingest/register-kubernetes-agent" {
                    saw_register = true;
                }
                if path == "/runner-ingest/heartbeat" {
                    saw_heartbeat = true;
                }
                if saw_register && saw_heartbeat {
                    let _ = tx.send(true);
                    break;
                }
            }
            (saw_register, saw_heartbeat)
        };
        let (out, (saw_register, saw_heartbeat)) =
            tokio::time::timeout(Duration::from_secs(30), async {
                tokio::join!(
                    run_runner_cli_async(["oneuptime-runner"], &env, rx),
                    stop_after_heartbeat
                )
            })
            .await?;
        assert!(saw_register);
        assert!(saw_heartbeat);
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
    async fn a_running_runner_with_otlp_self_telemetry_wires_collector_and_signs_off(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (url, mut calls) = fake_oneuptime().await?;
        let temp = tempfile::TempDir::new()?;
        let mut env = runner_env(&url, &free_port()?, &temp);
        env.set("OPENTELEMETRY_EXPORTER_OTLP_ENDPOINT", &url);
        env.set(
            "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
            "x-oneuptime-token=test-otlp-token",
        );
        let (tx, rx) = watch::channel(false);
        let stop_once_connected = async {
            let first = calls.recv().await;
            let _ = tx.send(true);
            first
        };
        let (out, first) = tokio::time::timeout(Duration::from_secs(60), async {
            tokio::join!(
                run_runner_cli_async(["oneuptime-runner"], &env, rx),
                stop_once_connected
            )
        })
        .await?;
        assert!(first.is_some());
        assert_eq!(
            out?,
            r#"{"binary":"oneuptime-runner","status":"disconnected"}"#
        );
        Ok(())
    }
}
