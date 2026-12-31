//! Unified OneUptime native Rust agent (`oneuptime-agent`).
//!
//! Supports modular `--collector=<list>` execution for all 6 collectors
//! (`host`, `host-ai`, `k8s-logs`, `k8s-cost`, `k8s-ai`, `resource-ai`) as
//! well as backward-compatible `InfrastructureAgent` service subcommands
//! (`configure`, `run`, `start`, `stop`, `restart`, `uninstall`, `status`,
//! `logs`).

/// The packages' program and the images' is static, with musl's C library in it. musl's own
/// allocator hands memory back to the system piece by piece: a log tailer spent twice the
/// processor time on a line that it does with this one.
#[cfg(target_env = "musl")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

mod service_controllers;
#[cfg(test)]
mod tests;

pub use service_controllers::*;

use clap::{Args, Parser, Subcommand};
use ou_agent::build_default_registry;
use ou_agent::config::{
    parse_collector_list, resolve_log_path, resolved_agent_version, AgentRuntimeConfig,
    CollectorKind, ConfigError, HostConfigFile,
};
use ou_agent::framework::{build_shared_http_client, CollectorContext, CollectorRegistry};
use ou_agent::health::{start_health_server, HealthState};
use ou_agent::openstack_ai::{
    execute_openstack_guarded_command, format_resource_output, get_openstack_dry_run_command,
    read_openstack_change_reach, OPENSTACK_COMMAND_ROUTES,
};
use ou_agent::otlp::{OtlpExporter, OtlpExporterConfig};
use ou_agent::redact::mask_secret;
use ou_agent::resource_ai::{
    evaluate_for_auto_execution, evaluate_resource_argv, AiResourceType, PrepareGuard,
    ResourceAiConfig, ResourceCommandJob,
};
use ou_config::EnvSource;
use ou_runtime::listen::address;
use ou_runtime::printing;
#[cfg(not(test))]
use ou_runtime::LogStream;
use serde_json::json;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
#[cfg(not(test))]
use tracing::error;
use tracing::info;
use tracing::warn;

/// Default systemd unit name matching legacy `InfrastructureAgent`.
pub const INFRA_SERVICE_NAME: &str = "oneuptime-infrastructure-agent";

/// The macOS launchd job's label, the Go agent's: kardianos/service named
/// the job after the service, in `/Library/LaunchDaemons/<label>.plist`, so
/// `stop`, `status` and `uninstall` find a job an earlier agent installed.
pub const LAUNCHD_SERVICE_LABEL: &str = INFRA_SERVICE_NAME;

/// Default maximum log file size before rotation (10 MiB, matching Go agent).
pub const MAX_LOG_FILE_BYTES: u64 = 10 * 1024 * 1024;

/// Where the docs list the systems the agent runs on, and say what to do on
/// one it does not: the install script points there too.
pub const SUPPORTED_SYSTEMS_DOCS_URL: &str =
    "https://oneuptime.com/docs/monitor/server-monitor#supported-systems";

/// The directory systemd makes when it runs the system, which
/// `sd_booted(3)` checks. `ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR` names another
/// one (for tests).
pub const SYSTEMD_RUNTIME_DIR: &str = "/run/systemd/system";

/// The directory OpenRC makes when it runs the system (Alpine Linux, Gentoo,
/// Artix). `ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR` names another one (for tests).
pub const OPENRC_RUNTIME_DIR: &str = "/run/openrc";

/// The OpenRC init-script interpreter (`/sbin/openrc-run`).
/// `ONEUPTIME_AGENT_OPENRC_RUN_BIN` names another one (for tests).
pub const OPENRC_RUN_BIN: &str = "/sbin/openrc-run";

/// The SysV init script directory (`/etc/init.d`).
/// `ONEUPTIME_AGENT_SYSV_INIT_DIR` names another one (for tests).
pub const SYSV_INIT_DIR: &str = "/etc/init.d";

/// The FreeBSD local rc.d script directory (`/usr/local/etc/rc.d`).
/// `ONEUPTIME_AGENT_FREEBSD_RC_DIR` names another one (for tests).
pub const FREEBSD_RC_DIR: &str = "/usr/local/etc/rc.d";

/// The OpenBSD rc.d script directory (`/etc/rc.d`).
/// `ONEUPTIME_AGENT_OPENBSD_RC_DIR` names another one (for tests).
pub const OPENBSD_RC_DIR: &str = "/etc/rc.d";

/// The files os-release(5) names a system in, in the order it reads them.
/// `ONEUPTIME_AGENT_OS_RELEASE` names another one (for tests).
pub const OS_RELEASE_FILES: [&str; 2] = ["/etc/os-release", "/usr/lib/os-release"];

#[cfg(all(windows, not(test)))]
mod windows_service_host;

/// The host agent's log file, once a daemon running the host collector has
/// started: from then on what the agent logs goes there too, as the Go
/// agent's did, for `logs` to read. Under systemd the console is the
/// journal; under launchd and the Windows service manager it is no one's.
#[cfg(not(test))]
pub(crate) static HOST_LOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The console, and the host agent's log file once there is one.
#[cfg(not(test))]
#[derive(Debug)]
pub(crate) struct ConsoleAndLogFile;

#[cfg(not(test))]
impl Write for ConsoleAndLogFile {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Some(path) = HOST_LOG_FILE.get() {
            // A log file that cannot be written must not stop the agent.
            let _ = append_rotated_log_bytes(path, bytes, MAX_LOG_FILE_BYTES);
        }
        printing::Printer(LogStream::Stderr).write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Top-level CLI for `oneuptime-agent`.
#[derive(Debug, Parser)]
#[command(
    name = "oneuptime-agent",
    version,
    about = "Unified OneUptime host, container, Kubernetes, and AI agent"
)]
pub struct AgentCli {
    /// Comma-separated collector modules to enable (default: `host`).
    #[arg(long, default_value = "host")]
    pub collector: String,
    /// Print validated agent configuration as JSON and exit.
    #[arg(long)]
    pub check_config: bool,
    /// Optional bind host override for the local health server (default: `HEALTH_HOST`, or every
    /// address, IPv4 and IPv6; `127.0.0.1` for an AI agent).
    #[arg(long)]
    pub health_host: Option<String>,
    /// Optional bind port override for the local health server (default: `HEALTH_PORT` or `13133`).
    #[arg(long)]
    pub health_port: Option<u16>,
    /// Disable the local health HTTP server.
    #[arg(long)]
    pub no_health_server: bool,
    /// Backward-compatible InfrastructureAgent lifecycle subcommands.
    #[command(subcommand)]
    pub command: Option<AgentCommand>,
}

/// Backward-compatible `InfrastructureAgent` subcommands.
#[derive(Debug, Subcommand)]
pub enum AgentCommand {
    /// Write server monitor credentials and proxy settings into `config.json`.
    Configure(ConfigureArgs),
    /// Run the agent in the foreground (used by systemd and containers).
    Run(RunArgs),
    /// Start the installed system service.
    Start,
    /// Stop the installed system service.
    Stop,
    /// Restart the installed system service.
    Restart,
    /// Stop/disable/remove the installed system service and remove `config.json`.
    Uninstall,
    /// Display service status (`Service is running` / `Service is stopped`).
    Status(StatusArgs),
    /// Display recent logs from the log file or system service journal.
    Logs(LogsArgs),
    /// Run resource AI policy evaluation and guarded execution (used by E2E rigs and diagnostics).
    ResourceAi(ResourceAiArgs),
}

/// Subcommands for `oneuptime-agent resource-ai`.
#[derive(Debug, Args)]
pub struct ResourceAiArgs {
    #[command(subcommand)]
    pub action: ResourceAiAction,
}

#[derive(Debug, Subcommand)]
pub enum ResourceAiAction {
    /// Print the OpenStack read command route catalog as JSON.
    Routes,
    /// Evaluate an argv through the agent's resource command policy and print JSON.
    Evaluate(ResourceAiEvaluateArgs),
    /// Evaluate the auto-execution approval ladder for an OpenStack command.
    AutoExec(ResourceAiAutoExecArgs),
    /// Return the `openstack dry-run <change>` command for a change, or null.
    DryRunCommand(ResourceAiDryRunArgs),
    /// Parse `oneuptime-openstack-reach` output from stdin and print JSON.
    ParseReach,
    /// Run `PrepareGuard` and execute a guarded OpenStack command using process env credentials.
    Exec(ResourceAiExecArgs),
}

#[derive(Debug, Args)]
pub struct ResourceAiEvaluateArgs {
    /// Resource type (`openstack`, `docker`, etc.).
    #[arg(long, default_value = "openstack")]
    pub resource_type: String,
    /// Command argv tokens (pass after `--`).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub argv: Vec<String>,
}

#[derive(Debug, Args)]
pub struct ResourceAiAutoExecArgs {
    /// Allowlist command patterns (repeatable).
    #[arg(long = "allowlist")]
    pub allowlist: Vec<String>,
    /// Whether approval bypass is enabled.
    #[arg(long)]
    pub bypass_approval: bool,
    /// Full command string to evaluate.
    #[arg(long)]
    pub command: String,
}

#[derive(Debug, Args)]
pub struct ResourceAiDryRunArgs {
    /// Full change command string.
    #[arg(long)]
    pub command: String,
}

#[derive(Debug, Args)]
pub struct ResourceAiExecArgs {
    /// Job origin (`AiInvestigation` or `AiRemediation`).
    #[arg(long, default_value = "AiInvestigation")]
    pub origin: String,
    /// Claimed policy tier (`Read`, `SafeWrite`, or `RiskyWrite`).
    #[arg(long, default_value = "Read")]
    pub tier: String,
    /// Resource UUID expected by the guard.
    #[arg(long, default_value = "99999999-9999-4999-8999-999999999999")]
    pub resource_id: String,
    /// Command execution timeout in milliseconds.
    #[arg(long, default_value_t = 60_000)]
    pub timeout_ms: u64,
    /// If set, run `PrepareGuard::check` only and do not execute against the cloud.
    #[arg(long)]
    pub prepare_only: bool,
    /// Command argv tokens (pass after `--`).
    #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
    pub argv: Vec<String>,
}

/// Arguments for `oneuptime-agent configure`.
#[derive(Debug, Args)]
pub struct ConfigureArgs {
    /// Server monitor secret key (prefer `ONEUPTIME_SECRET_KEY` or `--secret-key-stdin`
    /// to avoid exposing credentials in process arguments and shell history).
    #[arg(long)]
    pub secret_key: Option<String>,
    /// Read the server monitor secret key from standard input.
    #[arg(long, conflicts_with = "secret_key")]
    pub secret_key_stdin: bool,
    /// Root OneUptime URL (`http://` or `https://`).
    #[arg(long)]
    pub oneuptime_url: String,
    /// Optional HTTP/HTTPS proxy URL.
    #[arg(long, default_value = "")]
    pub proxy_url: String,
    /// Optional proxy port.
    #[arg(long, default_value = "")]
    pub proxy_port: String,
    /// Optional proxy username.
    #[arg(long, default_value = "")]
    pub proxy_username: String,
    /// Optional proxy password (prefer `ONEUPTIME_PROXY_PASSWORD` or `--proxy-password-stdin`).
    #[arg(long)]
    pub proxy_password: Option<String>,
    /// Read the proxy password from standard input.
    #[arg(
        long,
        conflicts_with = "proxy_password",
        conflicts_with = "secret_key_stdin"
    )]
    pub proxy_password_stdin: bool,
    /// Output machine-readable JSON instead of the human status line.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `oneuptime-agent status`.
#[derive(Debug, Args, Default)]
pub struct StatusArgs {
    /// Output machine-readable JSON instead of `"Service is running"` / `"Service is stopped"`.
    #[arg(long)]
    pub json: bool,
}

/// Arguments for `oneuptime-agent run`.
#[derive(Debug, Args)]
pub struct RunArgs {
    /// Optional comma-separated collector list override (default: `host`).
    #[arg(long)]
    pub collector: Option<String>,
}

/// Arguments for `oneuptime-agent logs`.
#[derive(Debug, Args)]
pub struct LogsArgs {
    /// Number of recent log lines to print.
    #[arg(short = 'n', long, default_value_t = 100)]
    pub lines: usize,
    /// Follow live journal output.
    #[arg(short = 'f', long)]
    pub follow: bool,
}

/// Appends a line to the host agent log file, rotating to `<path>.1` when it reaches `max_bytes` (10 MiB).
pub fn append_rotated_log_line(path: &Path, line: &str, max_bytes: u64) -> std::io::Result<()> {
    append_rotated_log_bytes(path, format!("{line}\n").as_bytes(), max_bytes)
}

/// Appends `bytes` (whole lines) to the host agent log file, rotating to
/// `<path>.1` when it reaches `max_bytes` (10 MiB).
pub fn append_rotated_log_bytes(path: &Path, bytes: &[u8], max_bytes: u64) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    if let Ok(meta) = fs::metadata(path) {
        if meta.len() >= max_bytes {
            let rotated = PathBuf::from(format!("{}.1", path.display()));
            let _ = fs::rename(path, rotated);
        }
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(bytes)
}

/// Reads the last `max_lines` lines from a host agent log file.
pub fn read_log_file_tail(path: &Path, max_lines: usize) -> Result<String, String> {
    let file = fs::File::open(path)
        .map_err(|e| format!("failed to open log file '{}': {e}", path.display()))?;
    let reader = BufReader::new(file);
    let mut lines: Vec<String> = Vec::new();
    for line in reader.lines() {
        lines.push(line.map_err(|e| format!("failed reading log file: {e}"))?);
    }
    let start = lines.len().saturating_sub(max_lines);
    Ok(lines[start..].join("\n"))
}

/// Follows a log file live until `shutdown` signals `true`.
pub(crate) async fn follow_log_file(
    path: &Path,
    max_lines: usize,
    mut shutdown: watch::Receiver<bool>,
) -> Result<String, String> {
    let initial = read_log_file_tail(path, max_lines)?;
    if !initial.is_empty() {
        println!("{initial}");
    }
    let mut offset = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    loop {
        if *shutdown.borrow() {
            break;
        }
        if let Ok(mut file) = fs::File::open(path) {
            let len = file.metadata().map(|m| m.len()).unwrap_or(0);
            if len < offset {
                // Log file rotated; start from beginning of new file.
                offset = 0;
            }
            if len > offset && file.seek(SeekFrom::Start(offset)).is_ok() {
                let mut buf = String::new();
                if file.read_to_string(&mut buf).is_ok() && !buf.is_empty() {
                    print!("{buf}");
                    let _ = std::io::stdout().flush();
                    offset = len;
                }
            }
        }
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_millis(250)) => {}
            _ = shutdown.changed() => break,
        }
    }
    Ok(String::new())
}

pub(crate) fn config_summary(args: &[OsString], env: &EnvSource) -> Result<String, String> {
    let cli = AgentCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let collectors = parse_collector_list(&cli.collector).map_err(|e| e.to_string())?;
    if collectors.is_empty() {
        return Err("at least one collector must be specified".to_string());
    }
    let mut runtime =
        AgentRuntimeConfig::from_env(collectors.clone(), env).map_err(|e| e.to_string())?;
    let health_host_override = cli.health_host.is_some();
    if let Some(host) = cli.health_host {
        runtime.health_host = host;
    }
    if let Some(port) = cli.health_port {
        runtime.health_port = port;
    }
    let config_path = HostConfigFile::resolve_path(env);
    let names: Vec<&'static str> = collectors.iter().map(|c| c.as_str()).collect();
    let version = resolved_agent_version(env);
    Ok(json!({
        "binary": "oneuptime-agent",
        "version": version,
        "collectors": names,
        "checkConfig": cli.check_config,
        "endpoint": runtime.oneuptime_url,
        "healthServerEnabled": !cli.no_health_server && (runtime.health_server_enabled || cli.health_port.is_some() || health_host_override),
        "healthBind": address(&runtime.health_host, runtime.health_port),
        "configPath": config_path.display().to_string(),
        "logPath": resolve_log_path(env).display().to_string(),
    })
    .to_string())
}

pub(crate) fn validate_oneuptime_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("oneuptime_url must start with http:// or https://".to_string());
    }
    Ok(trimmed.to_string())
}

fn read_secret_from_stdin(field_name: &str) -> Result<String, String> {
    let mut buf = String::new();
    std::io::stdin()
        .read_to_string(&mut buf)
        .map_err(|e| format!("failed to read {field_name} from stdin: {e}"))?;
    Ok(buf.trim_end_matches(['\r', '\n']).trim().to_string())
}

pub(crate) fn handle_configure(
    args: &ConfigureArgs,
    controller: &dyn ServiceController,
    env: &EnvSource,
) -> Result<String, String> {
    // Before anything is saved: on a system without systemd, `configure`
    // used to save config.json and write a systemd unit, then fail (#14712).
    controller.check_supported()?;

    let secret_key = if args.secret_key_stdin {
        read_secret_from_stdin("secret_key")?
    } else if let Some(cli_key) = &args.secret_key {
        eprintln!(
            "Warning: passing --secret-key on the command line exposes it in process listings and shell history. Prefer ONEUPTIME_SECRET_KEY or --secret-key-stdin."
        );
        cli_key.trim().to_string()
    } else if let Some(env_key) = env.get_non_empty("ONEUPTIME_SECRET_KEY") {
        env_key.trim().to_string()
    } else {
        return Err(
            "secret_key is required (set ONEUPTIME_SECRET_KEY, pass --secret-key-stdin, or pass --secret-key)"
                .to_string(),
        );
    };
    if secret_key.is_empty() {
        return Err("secret_key cannot be empty".to_string());
    }

    let proxy_password = if args.proxy_password_stdin {
        read_secret_from_stdin("proxy_password")?
    } else if let Some(cli_pw) = &args.proxy_password {
        if !cli_pw.trim().is_empty() {
            eprintln!(
                "Warning: passing --proxy-password on the command line exposes it in process listings and shell history. Prefer ONEUPTIME_PROXY_PASSWORD or --proxy-password-stdin."
            );
        }
        cli_pw.trim().to_string()
    } else {
        env.get_non_empty("ONEUPTIME_PROXY_PASSWORD")
            .map(|v| v.trim().to_string())
            .unwrap_or_default()
    };

    let url = validate_oneuptime_url(&args.oneuptime_url)?;
    // The two checks above are exactly what `HostConfigFile::validate` requires.
    let cfg = HostConfigFile {
        secret_key,
        oneuptime_url: url.clone(),
        proxy_url: args.proxy_url.trim().to_string(),
        proxy_port: args.proxy_port.trim().to_string(),
        proxy_username: args.proxy_username.trim().to_string(),
        proxy_password,
    };
    // Before anything is saved, too: the service could only fail on a wrong port later.
    cfg.effective_proxy_url().map_err(|e| e.to_string())?;
    let path = HostConfigFile::resolve_path(env);
    cfg.save_to_path(&path).map_err(|e| e.to_string())?;
    let exec_path = std::env::current_exe()
        .unwrap_or_else(|_| PathBuf::from("/usr/bin/oneuptime-infrastructure-agent"));
    let installed_unit = controller.install(INFRA_SERVICE_NAME, &exec_path)?;
    if args.json {
        return Ok(json!({
            "status": "configured",
            "configPath": path.display().to_string(),
            "oneuptimeUrl": url,
            "secretKey": mask_secret(&cfg.secret_key),
            "proxyConfigured": !cfg.proxy_url.is_empty(),
            "serviceInstalled": installed_unit,
        })
        .to_string());
    }
    Ok(
        "Service installed. Run the service using 'oneuptime-infrastructure-agent start'"
            .to_string(),
    )
}

pub(crate) fn handle_start(
    controller: &dyn ServiceController,
    env: &EnvSource,
) -> Result<String, String> {
    // Not "run configure" on a system where `configure` cannot install it.
    controller.check_supported()?;
    let path = HostConfigFile::resolve_path(env);
    match HostConfigFile::load_from_path(&path) {
        Ok(cfg) => cfg.validate().map_err(|_| {
            "Service configuration not found or is incomplete. Please run 'oneuptime-infrastructure-agent configure' to configure the service.".to_string()
        })?,
        // It is there, and only its owner may read it: whether this user may start the
        // service is for the service manager to say.
        Err(ConfigError::Io(error)) if error.kind() == ErrorKind::PermissionDenied => {}
        Err(_) => {
            return Err("Service configuration not found. Please run 'oneuptime-infrastructure-agent configure' to configure the service.".to_string());
        }
    }
    // Ensure service stays enabled across reboots even after an in-place reconfigure.
    let _ = controller.enable(INFRA_SERVICE_NAME);
    let msg = controller.start(INFRA_SERVICE_NAME)?;
    Ok(json!({ "service": INFRA_SERVICE_NAME, "action": "start", "output": msg }).to_string())
}

pub(crate) fn handle_status(
    args: &StatusArgs,
    controller: &dyn ServiceController,
    env: &EnvSource,
) -> Result<String, String> {
    let raw_state = controller.status(INFRA_SERVICE_NAME)?;
    let normalized = raw_state.trim().to_ascii_lowercase();
    let human_status = match normalized.as_str() {
        "" | "active" | "running" => "Service is running",
        "inactive" | "stopped" | "dead" | "failed" | "deactivating" => "Service is stopped",
        _ => "Service status unknown",
    };
    if !args.json {
        return Ok(human_status.to_string());
    }
    let path = HostConfigFile::resolve_path(env);
    let config_summary = match HostConfigFile::load_from_path(&path) {
        Ok(cfg) => json!({
            "present": true,
            "path": path.display().to_string(),
            "oneuptimeUrl": cfg.oneuptime_url,
            "secretKey": mask_secret(&cfg.secret_key),
            "proxyConfigured": !cfg.proxy_url.is_empty(),
        }),
        // There, but not readable by this user: not a missing one.
        Err(_) => json!({
            "present": path.exists(),
            "path": path.display().to_string(),
        }),
    };
    Ok(json!({
        "service": INFRA_SERVICE_NAME,
        "status": human_status,
        "serviceState": if raw_state.trim().is_empty() { "active" } else { raw_state.trim() },
        "config": config_summary,
    })
    .to_string())
}

pub(crate) fn handle_uninstall(
    controller: &dyn ServiceController,
    env: &EnvSource,
) -> Result<String, String> {
    let uninstall_note = controller
        .uninstall(INFRA_SERVICE_NAME)
        .unwrap_or_else(|e| format!("skipped ({e})"));
    let path = HostConfigFile::resolve_path(env);
    let config_removed = if path.exists() {
        HostConfigFile::remove_at_path(&path).map_err(|e| e.to_string())?;
        true
    } else {
        false
    };
    Ok(json!({
        "status": "uninstalled",
        "service": INFRA_SERVICE_NAME,
        "serviceUninstall": uninstall_note,
        "configRemoved": config_removed,
        "configPath": path.display().to_string(),
    })
    .to_string())
}

/// How long an agent that runs commands for OneUptime AI may take to stop, whatever it still
/// does: a container is ended after 10 seconds, a pod after 30. The other collectors have none;
/// they send what they still hold.
fn stop_limit(collectors: &[CollectorKind]) -> Option<Duration> {
    let runs = |kinds: &[CollectorKind]| collectors.iter().any(|kind| kinds.contains(kind));
    if runs(&[CollectorKind::K8sAi]) {
        Some(Duration::from_secs(26))
    } else if runs(&[CollectorKind::ResourceAi, CollectorKind::HostAi]) {
        Some(Duration::from_secs(9))
    } else {
        None
    }
}

/// Ends once the agent was told to stop `limit` ago; never without a limit.
async fn stopping_takes_too_long(mut shutdown: watch::Receiver<bool>, limit: Option<Duration>) {
    let Some(limit) = limit else {
        return std::future::pending().await;
    };
    if shutdown.wait_for(|stop| *stop).await.is_err() {
        // Nobody can tell it to stop any more.
        return std::future::pending().await;
    }
    tokio::time::sleep(limit).await;
}

/// Builds a [`CollectorContext`], starts the optional local health HTTP server,
/// and runs all requested collectors concurrently until `shutdown` fires.
pub async fn run_daemon(
    collectors: Vec<CollectorKind>,
    mut runtime: AgentRuntimeConfig,
    mut env: EnvSource,
    start_health: bool,
    registry: &CollectorRegistry,
    shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    let log = ou_runtime::log_filter_directives(env.get("RUST_LOG"), env.get("LOG_LEVEL"));
    if let (_, Some(warning)) = log {
        warn!("{warning}");
    }
    // The shared client first: it rejects a bad proxy, leaving the exporter (which
    // builds its client from the same proxy) to fail only on its retry WAL.
    let http =
        build_shared_http_client(&collectors, &mut runtime, &mut env).map_err(|e| e.to_string())?;
    let mut otlp_cfg = OtlpExporterConfig::new(
        runtime.oneuptime_url.clone(),
        runtime.ingestion_key.clone().unwrap_or_default(),
    );
    otlp_cfg.service_token = runtime.service_token.clone();
    otlp_cfg.proxy_url = runtime.proxy_url.clone();
    otlp_cfg.wal_dir = runtime.wal_dir.clone();
    otlp_cfg.wal_max_bytes = runtime.wal_max_bytes;
    otlp_cfg.max_retries = runtime.export_max_retries;
    let otlp = Arc::new(OtlpExporter::new(otlp_cfg).map_err(|e| e.to_string())?);
    let health = Arc::new(HealthState::new("oneuptime-agent"));

    if collectors.contains(&CollectorKind::Host) {
        let log_path = resolve_log_path(&env);
        #[cfg(not(test))]
        let _ = HOST_LOG_FILE.set(log_path.clone());
        let _ = append_rotated_log_line(
            &log_path,
            &format!(
                "starting oneuptime-agent version={} collectors=host",
                runtime.agent_version
            ),
            MAX_LOG_FILE_BYTES,
        );
    }

    let health_handle = if start_health {
        let (host, port) = (&runtime.health_host, runtime.health_port);
        let (bound, handle) =
            start_health_server(host, port, Arc::clone(&health), shutdown.clone())
                .await
                .map_err(|e| {
                    let bind = address(host, port);
                    format!("failed to bind health server at {bind}: {e}")
                })?;
        info!(address = %bound, "started oneuptime-agent health HTTP server");
        Some(handle)
    } else {
        None
    };

    let ctx = CollectorContext {
        config: Arc::new(runtime),
        env: Arc::new(env),
        otlp,
        health,
        http,
    };

    let limit = stop_limit(&collectors);
    let work = async {
        let collected = registry
            .run_selected(&collectors, ctx, shutdown.clone())
            .await;
        if let Some(handle) = health_handle {
            let _ = handle.await;
        }
        collected.map_err(|e| e.to_string())
    };
    let res = tokio::select! {
        res = work => res,
        () = stopping_takes_too_long(shutdown.clone(), limit) => {
            warn!("Stopping took too long; the agent ends now.");
            Ok(())
        }
    };
    res
}

/// Full asynchronous CLI dispatcher (testable with mock controller, custom
/// registry, and programmatic shutdown channel).
pub async fn execute_cli<I, T>(
    args: I,
    env: EnvSource,
    controller: &dyn ServiceController,
    registry: &CollectorRegistry,
    shutdown: watch::Receiver<bool>,
) -> Result<Option<String>, String>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let raw_args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    dispatch_cli(raw_args, env, controller, registry, shutdown).await
}

pub(crate) async fn dispatch_cli(
    raw_args: Vec<OsString>,
    env: EnvSource,
    controller: &dyn ServiceController,
    registry: &CollectorRegistry,
    shutdown: watch::Receiver<bool>,
) -> Result<Option<String>, String> {
    let cli = match AgentCli::try_parse_from(&raw_args) {
        Ok(cli) => cli,
        // Its help or its version, which somebody asked for, is an answer and no error.
        Err(asked) if !asked.use_stderr() => {
            return Ok(Some(asked.to_string().trim_end().to_string()));
        }
        Err(wrong) => return Err(wrong.to_string()),
    };

    if cli.check_config {
        let summary = config_summary(&raw_args, &env)?;
        return Ok(Some(summary));
    }

    match &cli.command {
        Some(AgentCommand::Configure(cfg_args)) => {
            return Ok(Some(handle_configure(cfg_args, controller, &env)?));
        }
        Some(AgentCommand::Start) => {
            return Ok(Some(handle_start(controller, &env)?));
        }
        Some(AgentCommand::Stop) => {
            let msg = controller.stop(INFRA_SERVICE_NAME)?;
            return Ok(Some(
                json!({ "service": INFRA_SERVICE_NAME, "action": "stop", "output": msg })
                    .to_string(),
            ));
        }
        Some(AgentCommand::Restart) => {
            let msg = controller.restart(INFRA_SERVICE_NAME)?;
            return Ok(Some(
                json!({ "service": INFRA_SERVICE_NAME, "action": "restart", "output": msg })
                    .to_string(),
            ));
        }
        Some(AgentCommand::Uninstall) => {
            return Ok(Some(handle_uninstall(controller, &env)?));
        }
        Some(AgentCommand::Status(status_args)) => {
            return Ok(Some(handle_status(status_args, controller, &env)?));
        }
        Some(AgentCommand::Logs(log_args)) => {
            let log_path = resolve_log_path(&env);
            let out = if log_path.exists() {
                if log_args.follow {
                    follow_log_file(&log_path, log_args.lines, shutdown).await?
                } else {
                    read_log_file_tail(&log_path, log_args.lines)?
                }
            } else {
                controller.logs(INFRA_SERVICE_NAME, log_args.lines, log_args.follow)?
            };
            return Ok(Some(out));
        }
        Some(AgentCommand::ResourceAi(resource_args)) => {
            return handle_resource_ai_command(resource_args, &env)
                .await
                .map(Some);
        }
        Some(AgentCommand::Run(run_args)) => {
            let list = run_args
                .collector
                .as_deref()
                .unwrap_or(cli.collector.as_str());
            return resolve_and_run_daemon(list, &cli, env, registry, shutdown)
                .await
                .map(|()| None);
        }
        None => {}
    }

    resolve_and_run_daemon(&cli.collector, &cli, env, registry, shutdown)
        .await
        .map(|()| None)
}

pub(crate) async fn handle_resource_ai_command(
    args: &ResourceAiArgs,
    env: &EnvSource,
) -> Result<String, String> {
    match &args.action {
        ResourceAiAction::Routes => {
            let routes: Vec<serde_json::Value> = OPENSTACK_COMMAND_ROUTES
                .iter()
                .map(|r| {
                    json!({
                        "command": r.command,
                        "service": r.service.as_str(),
                    })
                })
                .collect();
            serde_json::to_string(&routes).map_err(|e| e.to_string())
        }
        ResourceAiAction::Evaluate(eval_args) => {
            let rt = AiResourceType::parse(&eval_args.resource_type)
                .ok_or_else(|| format!("unknown resource type: {}", eval_args.resource_type))?;
            let result = evaluate_resource_argv(rt, &eval_args.argv);
            serde_json::to_string(&json!({
                "tier": result.tier.as_str(),
                "reason": result.reason,
                "program": result.program,
                "args": result.args,
                "verb": result.verb,
                "displayCommand": result.display_command,
                "targets": result.targets,
                "requiresHuman": result.requires_human,
            }))
            .map_err(|e| e.to_string())
        }
        ResourceAiAction::AutoExec(auto_args) => {
            // Node's ladder (`evaluateForAutoExecution`), the one the agent judges a job by.
            let eval = evaluate_for_auto_execution(
                AiResourceType::OpenStackCloud,
                &auto_args.command,
                &auto_args.allowlist,
                auto_args.bypass_approval,
            );
            serde_json::to_string(&json!({
                "verdict": eval.verdict,
                "requiresHuman": eval.requires_human,
                "tier": eval.tier.as_str(),
                "reason": eval.reason,
            }))
            .map_err(|e| e.to_string())
        }
        ResourceAiAction::DryRunCommand(dry_args) => {
            let dry = get_openstack_dry_run_command(&dry_args.command);
            serde_json::to_string(&json!({ "dryRunCommand": dry })).map_err(|e| e.to_string())
        }
        ResourceAiAction::ParseReach => {
            let mut input = String::new();
            std::io::stdin()
                .read_to_string(&mut input)
                .map_err(|e| format!("failed to read reach stdin: {e}"))?;
            let reach = read_openstack_change_reach(&input);
            serde_json::to_string(&reach).map_err(|e| e.to_string())
        }
        ResourceAiAction::Exec(exec_args) => {
            let config = ResourceAiConfig::from_env(env, Some(AiResourceType::OpenStackCloud));
            let program = exec_args.argv.first().cloned().unwrap_or_default();
            let cmd_args: Vec<String> = exec_args.argv.iter().skip(1).cloned().collect();
            let job = ResourceCommandJob {
                job_id: "rig-job".to_string(),
                origin: exec_args.origin.clone(),
                payload: json!({
                    "resourceType": "OpenStackCloud",
                    "resourceId": exec_args.resource_id,
                    "resourceIdentifier": config.resource_identifier,
                    "program": program,
                    "args": cmd_args,
                    "tier": exec_args.tier,
                }),
                timeout_in_ms: Some(exec_args.timeout_ms),
            };
            match PrepareGuard::check(&config, &job, Some(&exec_args.resource_id), &[]) {
                Err(refusal) => serde_json::to_string(&json!({
                    "allowWrites": config.allow_writes,
                    "refusal": refusal,
                    "result": serde_json::Value::Null,
                }))
                .map_err(|e| e.to_string()),
                Ok(_guarded) if exec_args.prepare_only => serde_json::to_string(&json!({
                    "allowWrites": config.allow_writes,
                    "refusal": serde_json::Value::Null,
                    "result": serde_json::Value::Null,
                }))
                .map_err(|e| e.to_string()),
                Ok(guarded) => {
                    let exec_result =
                        execute_openstack_guarded_command(&config, env, &guarded).await;
                    let formatted_output = format_resource_output(&exec_result);
                    serde_json::to_string(&json!({
                        "allowWrites": config.allow_writes,
                        "refusal": serde_json::Value::Null,
                        "result": {
                            "success": exec_result.success,
                            "exitCode": if exec_result.exit_code >= 0 {
                                serde_json::Value::Number(exec_result.exit_code.into())
                            } else {
                                serde_json::Value::Null
                            },
                            "output": formatted_output,
                            "errorMessage": exec_result.error,
                        }
                    }))
                    .map_err(|e| e.to_string())
                }
            }
        }
    }
}

pub(crate) async fn resolve_and_run_daemon(
    collector_list: &str,
    cli: &AgentCli,
    env: EnvSource,
    registry: &CollectorRegistry,
    shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    let collectors = parse_collector_list(collector_list).map_err(|e| e.to_string())?;
    if collectors.is_empty() {
        return Err("at least one collector must be specified".to_string());
    }
    // What runs on does not wait for whoever reads its log.
    printing::start_thread();
    let mut runtime =
        AgentRuntimeConfig::from_env(collectors.clone(), &env).map_err(|e| e.to_string())?;
    let explicit_health = cli.health_host.is_some() || cli.health_port.is_some();
    if let Some(host) = &cli.health_host {
        runtime.health_host = host.clone();
    }
    if let Some(port) = cli.health_port {
        runtime.health_port = port;
    }
    let start_health = !cli.no_health_server && (runtime.health_server_enabled || explicit_health);
    run_daemon(collectors, runtime, env, start_health, registry, shutdown).await
}

/// Sends `true` on `tx` at the first Ctrl-C (SIGINT) or SIGTERM.
#[cfg(not(test))]
pub(crate) async fn wait_for_shutdown_signal(tx: watch::Sender<bool>) {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        // A SIGTERM that cannot be watched disables this branch.
        Some(()) = terminate_signal() => {}
    }
    let _ = tx.send(true);
}

/// Resolves at SIGTERM, or to `None` when SIGTERM cannot be watched.
#[cfg(all(unix, not(test)))]
pub(crate) async fn terminate_signal() -> Option<()> {
    use tokio::signal::unix::{signal, SignalKind};
    signal(SignalKind::terminate()).ok()?.recv().await
}

/// Platforms without SIGTERM only stop on Ctrl-C.
#[cfg(all(not(unix), not(test)))]
pub(crate) async fn terminate_signal() -> Option<()> {
    None
}

/// What the log lets through: `RUST_LOG`, else `LOG_LEVEL`, as every OneUptime program reads
/// them.
#[cfg(not(test))]
fn log_filter() -> tracing_subscriber::EnvFilter {
    let setting = |name| std::env::var(name).ok();
    let (rust_log, log_level) = (setting("RUST_LOG"), setting("LOG_LEVEL"));
    ou_runtime::log_filter(rust_log.as_deref(), log_level.as_deref()).0
}

#[cfg(not(test))]
pub(crate) fn main() -> ExitCode {
    ou_runtime::start_program();
    // Started by Windows' service manager, `run` must connect to it before
    // anything else (#14469); started from a console, it runs as a command.
    #[cfg(windows)]
    if let Some(exit_code) = windows_service_host::run_if_started_by_service_manager() {
        return exit_code;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(log_filter())
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(|| ConsoleAndLogFile)
        .try_init();
    ou_http_kit::warn_if_nothing_is_checked();

    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => {
            let code = runtime.block_on(run_command());
            // What still runs is given up: a name lookup nobody answers would hold it back.
            runtime.shutdown_timeout(Duration::from_millis(500));
            printing::finish();
            code
        }
        Err(err) => {
            eprintln!("cannot start the agent's runtime: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the command line's command, stopping a daemon at Ctrl-C or SIGTERM.
#[cfg(not(test))]
pub(crate) async fn run_command() -> ExitCode {
    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(wait_for_shutdown_signal(shutdown_tx));

    let args: Vec<OsString> = std::env::args_os().collect();
    let controller = default_service_controller(&env);
    // A service command writes what it did, or why it failed, to the agent's
    // log as well as the console, as the Go agent's did; but not on a system
    // the agent cannot run as a service on, where the command changes
    // nothing, the log's folder included (#14712).
    let logged_as = service_command_name(&args)
        .filter(|_| controller.check_supported().is_ok())
        .map(|name| (name, resolve_log_path(&env)));
    let log = |line: String| {
        if let Some((_, path)) = &logged_as {
            let _ = append_rotated_log_line(path, &line, MAX_LOG_FILE_BYTES);
        }
    };
    let registry = build_default_registry();
    match execute_cli(args, env, controller.as_ref(), &registry, shutdown_rx).await {
        Ok(Some(out)) => {
            if let Some((name, _)) = &logged_as {
                log(format!("{name}: {out}"));
            }
            printing::print_last(LogStream::Stdout, &out);
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            if let Some((name, _)) = &logged_as {
                log(format!("{name} failed: {err}"));
            }
            if HOST_LOG_FILE.get().is_some() {
                error!(error = %err, "oneuptime-agent failed");
            } else {
                printing::print_last(LogStream::Stderr, &err);
            }
            ExitCode::FAILURE
        }
    }
}

/// The service command `args` run, which writes its result to the agent's
/// log: not `run` (the daemon logs for itself), `logs` or `resource-ai`.
#[cfg(not(test))]
pub(crate) fn service_command_name(args: &[OsString]) -> Option<&'static str> {
    match AgentCli::try_parse_from(args).ok()?.command? {
        AgentCommand::Configure(_) => Some("configure"),
        AgentCommand::Start => Some("start"),
        AgentCommand::Stop => Some("stop"),
        AgentCommand::Restart => Some("restart"),
        AgentCommand::Uninstall => Some("uninstall"),
        AgentCommand::Status(_) => Some("status"),
        AgentCommand::Run(_) | AgentCommand::Logs(_) | AgentCommand::ResourceAi(_) => None,
    }
}
