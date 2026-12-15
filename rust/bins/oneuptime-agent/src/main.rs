//! Unified OneUptime native Rust agent (`oneuptime-agent`).
//!
//! Supports modular `--collector=<list>` execution for all 10 collectors
//! (`host`, `docker`, `podman`, `docker-swarm`, `proxmox`, `host-ai`,
//! `k8s-logs`, `k8s-cost`, `k8s-ai`, `resource-ai`) as well as backward-
//! compatible `InfrastructureAgent` service subcommands (`configure`, `run`,
//! `start`, `stop`, `restart`, `uninstall`, `status`, `logs`).

use clap::{Args, Parser, Subcommand};
use ou_agent::build_default_registry;
use ou_agent::config::{
    parse_collector_list, AgentRuntimeConfig, CollectorKind, HostConfigFile, SUPPORTED_COLLECTORS,
};
use ou_agent::framework::{build_http_client, CollectorContext, CollectorRegistry};
use ou_agent::health::{start_health_server, HealthState};
use ou_agent::openstack_ai::{
    evaluate_openstack_auto_execution, execute_openstack_guarded_command, format_resource_output,
    get_openstack_dry_run_command, read_openstack_change_reach, OPENSTACK_COMMAND_ROUTES,
};
use ou_agent::otlp::{OtlpExporter, OtlpExporterConfig};
use ou_agent::redact::mask_secret;
use ou_agent::resource_ai::{
    evaluate_resource_argv, AiResourceType, PrepareGuard, ResourceAiConfig, ResourceCommandJob,
};
use ou_config::EnvSource;
use serde_json::json;
use std::ffi::OsString;
use std::io::Read;
use std::net::SocketAddr;
use std::process::Command;
#[cfg(not(test))]
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
#[cfg(not(test))]
use tracing::error;
use tracing::info;

/// Re-exported supported collector names for callers and contract checks.
pub const AGENT_SUPPORTED_COLLECTORS: &[&str] = SUPPORTED_COLLECTORS;

/// Default systemd unit name matching legacy `InfrastructureAgent`.
pub const INFRA_SERVICE_NAME: &str = "oneuptime-infrastructure-agent";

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
    /// Optional bind host override for the local health server (default: `HEALTH_HOST` or `0.0.0.0`).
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
    /// Stop/disable the installed system service and remove `config.json`.
    Uninstall,
    /// Display service status and masked `config.json` summary.
    Status,
    /// Display recent logs from the system service journal.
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
    /// Server monitor secret key.
    #[arg(long)]
    pub secret_key: String,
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
    /// Optional proxy password.
    #[arg(long, default_value = "")]
    pub proxy_password: String,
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

/// Abstraction over OS service management (`systemctl` / `journalctl`) so
/// every subcommand is deterministically unit-testable without root privileges.
pub trait ServiceController: Send + Sync + std::fmt::Debug {
    fn start(&self, service: &str) -> Result<String, String>;
    fn stop(&self, service: &str) -> Result<String, String>;
    fn restart(&self, service: &str) -> Result<String, String>;
    fn disable(&self, service: &str) -> Result<String, String>;
    fn status(&self, service: &str) -> Result<String, String>;
    fn logs(&self, service: &str, lines: usize, follow: bool) -> Result<String, String>;
}

/// Production Linux `systemd` / `journalctl` controller.
#[derive(Debug)]
pub struct SystemdController {
    systemctl_bin: String,
    journalctl_bin: String,
}

impl Default for SystemdController {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemdController {
    /// Creates a production controller invoking `systemctl` and `journalctl`.
    pub fn new() -> Self {
        Self {
            systemctl_bin: "systemctl".to_string(),
            journalctl_bin: "journalctl".to_string(),
        }
    }

    /// Creates a controller with custom binary paths (for deterministic tests).
    pub fn with_binaries(
        systemctl_bin: impl Into<String>,
        journalctl_bin: impl Into<String>,
    ) -> Self {
        Self {
            systemctl_bin: systemctl_bin.into(),
            journalctl_bin: journalctl_bin.into(),
        }
    }

    fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
        let out = Command::new(program)
            .args(args)
            .output()
            .map_err(|e| format!("failed to run {program}: {e}"))?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() {
            Ok(if stdout.is_empty() { stderr } else { stdout })
        } else {
            let detail = if !stderr.is_empty() { stderr } else { stdout };
            Err(format!(
                "{program} {} failed (exit {:?}): {detail}",
                args.join(" "),
                out.status.code()
            ))
        }
    }
}

impl ServiceController for SystemdController {
    fn start(&self, service: &str) -> Result<String, String> {
        Self::run_cmd(&self.systemctl_bin, &["start", service])
    }

    fn stop(&self, service: &str) -> Result<String, String> {
        Self::run_cmd(&self.systemctl_bin, &["stop", service])
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        Self::run_cmd(&self.systemctl_bin, &["restart", service])
    }

    fn disable(&self, service: &str) -> Result<String, String> {
        Self::run_cmd(&self.systemctl_bin, &["disable", service])
    }

    fn status(&self, service: &str) -> Result<String, String> {
        Self::run_cmd(&self.systemctl_bin, &["is-active", service])
    }

    fn logs(&self, service: &str, lines: usize, follow: bool) -> Result<String, String> {
        let lines_str = lines.to_string();
        let mut args = vec!["-u", service, "-n", &lines_str, "--no-pager"];
        if follow {
            args.push("-f");
        }
        Self::run_cmd(&self.journalctl_bin, &args)
    }
}

/// Validates and prints the JSON configuration summary (kept compatible with
/// the Phase 1 CLI contract and `--check-config`).
pub fn run_agent_cli<I, T>(args: I, env: &EnvSource) -> Result<String, String>
where
    I: IntoIterator<Item = T>,
    T: Into<OsString> + Clone,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    config_summary(&args, env)
}

fn config_summary(args: &[OsString], env: &EnvSource) -> Result<String, String> {
    let cli = AgentCli::try_parse_from(args).map_err(|e| e.to_string())?;
    let collectors = parse_collector_list(&cli.collector).map_err(|e| e.to_string())?;
    if collectors.is_empty() {
        return Err("at least one collector must be specified".to_string());
    }
    let mut runtime =
        AgentRuntimeConfig::from_env(collectors.clone(), env).map_err(|e| e.to_string())?;
    if let Some(host) = cli.health_host {
        runtime.health_host = host;
    }
    if let Some(port) = cli.health_port {
        runtime.health_port = port;
    }
    let config_path = HostConfigFile::resolve_path(env);
    let names: Vec<&'static str> = collectors.iter().map(|c| c.as_str()).collect();
    Ok(json!({
        "binary": "oneuptime-agent",
        "version": env!("CARGO_PKG_VERSION"),
        "collectors": names,
        "checkConfig": cli.check_config,
        "endpoint": runtime.oneuptime_url,
        "healthBind": format!("{}:{}", runtime.health_host, runtime.health_port),
        "configPath": config_path.display().to_string(),
    })
    .to_string())
}

fn validate_oneuptime_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("oneuptime_url must start with http:// or https://".to_string());
    }
    Ok(trimmed.to_string())
}

fn handle_configure(args: &ConfigureArgs, env: &EnvSource) -> Result<String, String> {
    if args.secret_key.trim().is_empty() {
        return Err("secret_key cannot be empty".to_string());
    }
    let url = validate_oneuptime_url(&args.oneuptime_url)?;
    // The two checks above are exactly what `HostConfigFile::validate` requires.
    let cfg = HostConfigFile {
        secret_key: args.secret_key.trim().to_string(),
        oneuptime_url: url.clone(),
        proxy_url: args.proxy_url.trim().to_string(),
        proxy_port: args.proxy_port.trim().to_string(),
        proxy_username: args.proxy_username.trim().to_string(),
        proxy_password: args.proxy_password.trim().to_string(),
    };
    let path = HostConfigFile::resolve_path(env);
    cfg.save_to_path(&path).map_err(|e| e.to_string())?;
    Ok(json!({
        "status": "configured",
        "configPath": path.display().to_string(),
        "oneuptimeUrl": url,
        "secretKey": mask_secret(&cfg.secret_key),
        "proxyConfigured": !cfg.proxy_url.is_empty(),
    })
    .to_string())
}

fn handle_status(controller: &dyn ServiceController, env: &EnvSource) -> Result<String, String> {
    let service_state = match controller.status(INFRA_SERVICE_NAME) {
        Ok(state) if !state.trim().is_empty() => state,
        Ok(_) => "active".to_string(),
        Err(err) => format!("inactive ({err})"),
    };
    let path = HostConfigFile::resolve_path(env);
    let config_summary = match HostConfigFile::load_from_path(&path) {
        Ok(cfg) => json!({
            "present": true,
            "path": path.display().to_string(),
            "oneuptimeUrl": cfg.oneuptime_url,
            "secretKey": mask_secret(&cfg.secret_key),
            "proxyConfigured": !cfg.proxy_url.is_empty(),
        }),
        Err(_) => json!({
            "present": false,
            "path": path.display().to_string(),
        }),
    };
    Ok(json!({
        "service": INFRA_SERVICE_NAME,
        "serviceState": service_state,
        "config": config_summary,
    })
    .to_string())
}

fn handle_uninstall(controller: &dyn ServiceController, env: &EnvSource) -> Result<String, String> {
    let stop_note = controller
        .stop(INFRA_SERVICE_NAME)
        .unwrap_or_else(|e| format!("skipped ({e})"));
    let disable_note = controller
        .disable(INFRA_SERVICE_NAME)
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
        "stop": stop_note,
        "disable": disable_note,
        "configRemoved": config_removed,
        "configPath": path.display().to_string(),
    })
    .to_string())
}

/// Builds a [`CollectorContext`], starts the optional local health HTTP server,
/// and runs all requested collectors concurrently until `shutdown` fires.
pub async fn run_daemon(
    collectors: Vec<CollectorKind>,
    runtime: AgentRuntimeConfig,
    env: EnvSource,
    start_health: bool,
    registry: &CollectorRegistry,
    shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut otlp_cfg = OtlpExporterConfig::new(
        runtime.oneuptime_url.clone(),
        runtime.ingestion_key.clone().unwrap_or_default(),
    );
    otlp_cfg.service_token = runtime.service_token.clone();
    otlp_cfg.proxy_url = runtime.proxy_url.clone();
    otlp_cfg.wal_dir = runtime.wal_dir.clone();
    otlp_cfg.wal_max_bytes = runtime.wal_max_bytes;

    // The shared client first: it rejects a bad proxy, leaving the exporter (which
    // builds its client from the same proxy) to fail only on its retry WAL.
    let http = build_http_client(runtime.proxy_url.as_deref(), Duration::from_secs(30), true)
        .map_err(|e| e.to_string())?;
    let otlp = Arc::new(OtlpExporter::new(otlp_cfg).map_err(|e| e.to_string())?);
    let health = Arc::new(HealthState::new("oneuptime-agent"));

    let health_handle = if start_health {
        let bind_str = format!("{}:{}", runtime.health_host, runtime.health_port);
        let addr: SocketAddr = bind_str
            .parse()
            .map_err(|e| format!("invalid health bind address '{bind_str}': {e}"))?;
        let (bound, handle) = start_health_server(addr, Arc::clone(&health), shutdown.clone())
            .await
            .map_err(|e| format!("failed to bind health server at {bind_str}: {e}"))?;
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

    let res = registry
        .run_selected(&collectors, ctx, shutdown)
        .await
        .map_err(|e| e.to_string());

    if let Some(handle) = health_handle {
        let _ = handle.await;
    }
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

async fn dispatch_cli(
    raw_args: Vec<OsString>,
    env: EnvSource,
    controller: &dyn ServiceController,
    registry: &CollectorRegistry,
    shutdown: watch::Receiver<bool>,
) -> Result<Option<String>, String> {
    let cli = AgentCli::try_parse_from(&raw_args).map_err(|e| e.to_string())?;

    if cli.check_config {
        let summary = config_summary(&raw_args, &env)?;
        return Ok(Some(summary));
    }

    match &cli.command {
        Some(AgentCommand::Configure(cfg_args)) => {
            return Ok(Some(handle_configure(cfg_args, &env)?));
        }
        Some(AgentCommand::Start) => {
            let msg = controller.start(INFRA_SERVICE_NAME)?;
            return Ok(Some(
                json!({ "service": INFRA_SERVICE_NAME, "action": "start", "output": msg })
                    .to_string(),
            ));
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
        Some(AgentCommand::Status) => {
            return Ok(Some(handle_status(controller, &env)?));
        }
        Some(AgentCommand::Logs(log_args)) => {
            let out = controller.logs(INFRA_SERVICE_NAME, log_args.lines, log_args.follow)?;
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

async fn handle_resource_ai_command(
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
            let eval = evaluate_openstack_auto_execution(
                &auto_args.command,
                &auto_args.allowlist,
                auto_args.bypass_approval,
            );
            serde_json::to_string(&eval).map_err(|e| e.to_string())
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

async fn resolve_and_run_daemon(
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
    let mut runtime =
        AgentRuntimeConfig::from_env(collectors.clone(), &env).map_err(|e| e.to_string())?;
    if let Some(host) = &cli.health_host {
        runtime.health_host = host.clone();
    }
    if let Some(port) = cli.health_port {
        runtime.health_port = port;
    }
    run_daemon(
        collectors,
        runtime,
        env,
        !cli.no_health_server,
        registry,
        shutdown,
    )
    .await
}

/// Sends `true` on `tx` at the first Ctrl-C (SIGINT) or SIGTERM.
#[cfg(not(test))]
async fn wait_for_shutdown_signal(tx: watch::Sender<bool>) {
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        // A SIGTERM that cannot be watched disables this branch.
        Some(()) = terminate_signal() => {}
    }
    let _ = tx.send(true);
}

/// Resolves at SIGTERM, or to `None` when SIGTERM cannot be watched.
#[cfg(all(unix, not(test)))]
async fn terminate_signal() -> Option<()> {
    use tokio::signal::unix::{signal, SignalKind};
    signal(SignalKind::terminate()).ok()?.recv().await
}

/// Platforms without SIGTERM only stop on Ctrl-C.
#[cfg(all(not(unix), not(test)))]
async fn terminate_signal() -> Option<()> {
    None
}

#[cfg(not(test))]
#[tokio::main]
async fn main() -> ExitCode {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .try_init();

    let env = match EnvSource::from_process_env() {
        Ok(env) => env,
        Err(err) => {
            eprintln!("{err}");
            return ExitCode::FAILURE;
        }
    };

    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    tokio::spawn(wait_for_shutdown_signal(shutdown_tx));

    let registry = build_default_registry();
    let controller = SystemdController::default();
    match execute_cli(
        std::env::args_os(),
        env,
        &controller,
        &registry,
        shutdown_rx,
    )
    .await
    {
        Ok(Some(out)) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            error!(error = %err, "oneuptime-agent failed");
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_agent::framework::{AgentResult, Collector};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct MockController {
        calls: AtomicUsize,
        fail_status: bool,
    }

    impl ServiceController for MockController {
        fn start(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("started".to_string())
        }

        fn stop(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("stopped".to_string())
        }

        fn restart(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("restarted".to_string())
        }

        fn disable(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("disabled".to_string())
        }

        fn status(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail_status {
                Err("not running".to_string())
            } else {
                Ok("active".to_string())
            }
        }

        fn logs(&self, _service: &str, _lines: usize, _follow: bool) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("line1\nline2".to_string())
        }
    }

    #[derive(Debug)]
    struct IdleCollector {
        name: &'static str,
    }

    #[async_trait::async_trait]
    impl Collector for IdleCollector {
        fn name(&self) -> &'static str {
            self.name
        }

        async fn run(
            &self,
            _ctx: CollectorContext,
            mut shutdown: watch::Receiver<bool>,
        ) -> AgentResult<()> {
            if !*shutdown.borrow() {
                let _ = shutdown.changed().await;
            }
            Ok(())
        }
    }

    fn test_registry() -> CollectorRegistry {
        let mut reg = CollectorRegistry::new();
        reg.register(
            CollectorKind::Host,
            Arc::new(IdleCollector { name: "host" }),
        );
        reg.register(
            CollectorKind::K8sLogs,
            Arc::new(IdleCollector { name: "k8s-logs" }),
        );
        reg
    }

    #[test]
    fn agent_cli_validates_collectors_and_check_config() -> Result<(), Box<dyn std::error::Error>> {
        let out = run_agent_cli(
            [
                "oneuptime-agent",
                "--collector",
                "host,k8s-logs,resource-ai",
                "--health-host",
                "127.0.0.1",
                "--health-port",
                "14144",
                "--check-config",
            ],
            &EnvSource::from_pairs([("ONEUPTIME_URL", "https://status.example.com")]),
        )?;
        assert!(out.contains("k8s-logs"));
        assert!(out.contains("resource-ai"));
        assert!(out.contains("127.0.0.1:14144"));
        assert!(out.contains("https://status.example.com"));

        assert!(run_agent_cli(
            ["oneuptime-agent", "--collector", "vmware"],
            &EnvSource::new()
        )
        .is_err());
        assert!(run_agent_cli(["oneuptime-agent", "--collector", ""], &EnvSource::new()).is_err());
        assert!(run_agent_cli(["oneuptime-agent", "--unknown-flag"], &EnvSource::new()).is_err());
        assert_eq!(AGENT_SUPPORTED_COLLECTORS.len(), 10);
        Ok(())
    }

    #[tokio::test]
    async fn configure_status_service_commands_and_uninstall_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let cfg_path = dir.path().join("config.json");
        let env = EnvSource::from_pairs([(
            "ONEUPTIME_AGENT_CONFIG_PATH",
            cfg_path.display().to_string(),
        )]);
        let ctrl = MockController::default();
        let reg = test_registry();
        let (_tx, rx) = watch::channel(false);

        // Configure validation errors
        assert!(execute_cli(
            [
                "oneuptime-agent",
                "configure",
                "--secret-key",
                "",
                "--oneuptime-url",
                "https://oneuptime.com"
            ],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());
        assert!(execute_cli(
            [
                "oneuptime-agent",
                "configure",
                "--secret-key",
                "abc12345",
                "--oneuptime-url",
                "ftp://bad"
            ],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());

        // Valid configure writes config.json and masks secret
        let cfg_out = execute_cli(
            [
                "oneuptime-agent",
                "configure",
                "--secret-key",
                "super-secret-key",
                "--oneuptime-url",
                "https://oneuptime.com/",
                "--proxy-url",
                "http://proxy.local",
                "--proxy-port",
                "8080",
            ],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?;
        let cfg_text = cfg_out.unwrap_or_default();
        assert!(cfg_text.contains("[REDACTED] (16 characters)"));
        assert!(!cfg_text.contains("super-secret-key"));
        assert!(cfg_path.exists());

        // Status reads active service + masked config
        let status_out = execute_cli(
            ["oneuptime-agent", "status"],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert!(status_out.contains("\"serviceState\":\"active\""));
        assert!(status_out.contains("\"present\":true"));

        // Start, stop, restart, logs
        for sub in ["start", "stop", "restart"] {
            let out = execute_cli(
                ["oneuptime-agent", sub],
                env.clone(),
                &ctrl,
                &reg,
                rx.clone(),
            )
            .await?
            .unwrap_or_default();
            assert!(out.contains(sub));
        }
        let logs_out = execute_cli(
            ["oneuptime-agent", "logs", "-n", "25", "-f"],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert!(logs_out.contains("line1"));

        // Check-config via execute_cli
        let check_out = execute_cli(
            ["oneuptime-agent", "--collector", "host", "--check-config"],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert!(check_out.contains("\"checkConfig\":true"));

        // Uninstall stops, disables, and deletes config.json
        let uninstall_out = execute_cli(
            ["oneuptime-agent", "uninstall"],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert!(uninstall_out.contains("\"configRemoved\":true"));
        assert!(!cfg_path.exists());

        // Second uninstall reports configRemoved:false, and failing status reports inactive
        let fail_ctrl = MockController {
            calls: AtomicUsize::new(0),
            fail_status: true,
        };
        let status_missing = execute_cli(
            ["oneuptime-agent", "status"],
            env.clone(),
            &fail_ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert!(status_missing.contains("\"present\":false"));
        assert!(status_missing.contains("inactive"));

        let uninstall2 = execute_cli(["oneuptime-agent", "uninstall"], env, &ctrl, &reg, rx)
            .await?
            .unwrap_or_default();
        assert!(uninstall2.contains("\"configRemoved\":false"));
        Ok(())
    }

    #[tokio::test]
    async fn daemon_default_and_run_subcommand_start_health_server_and_shut_down(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ctrl = MockController::default();
        let reg = test_registry();
        let env = EnvSource::new();

        // Default daemon mode with ephemeral health port (0)
        let (tx, rx) = watch::channel(false);
        let reg_ref = &reg;
        let run_fut = execute_cli(
            [
                "oneuptime-agent",
                "--collector",
                "host,k8s-logs",
                "--health-host",
                "127.0.0.1",
                "--health-port",
                "0",
            ],
            env.clone(),
            &ctrl,
            reg_ref,
            rx,
        );
        let stopper = async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let _ = tx.send(true);
        };
        let (res, ()) = tokio::join!(run_fut, stopper);
        assert!(res.is_ok());

        // `run` subcommand with --no-health-server
        let (tx2, rx2) = watch::channel(false);
        let run_fut2 = execute_cli(
            [
                "oneuptime-agent",
                "--no-health-server",
                "run",
                "--collector",
                "host",
            ],
            env.clone(),
            &ctrl,
            reg_ref,
            rx2,
        );
        let stopper2 = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let _ = tx2.send(true);
        };
        let (res2, ()) = tokio::join!(run_fut2, stopper2);
        assert!(res2.is_ok());

        // Invalid health bind address fails cleanly
        let (_tx3, rx3) = watch::channel(true);
        let bad_addr = execute_cli(
            [
                "oneuptime-agent",
                "--collector",
                "host",
                "--health-host",
                "not-an-ip",
                "--health-port",
                "0",
            ],
            env,
            &ctrl,
            reg_ref,
            rx3,
        )
        .await;
        assert!(bad_addr.is_err());

        // Default production registry builds cleanly
        let prod_reg = build_default_registry();
        assert_eq!(prod_reg.registered_kinds().len(), 10);
        Ok(())
    }

    #[test]
    fn systemd_controller_exercises_all_methods_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let def = SystemdController::default();
        assert!(format!("{def:?}").contains("systemctl"));
        let echo_ctrl = SystemdController::with_binaries("echo", "echo");
        assert!(echo_ctrl.start(INFRA_SERVICE_NAME)?.contains("start"));
        assert!(echo_ctrl.stop(INFRA_SERVICE_NAME)?.contains("stop"));
        assert!(echo_ctrl.restart(INFRA_SERVICE_NAME)?.contains("restart"));
        assert!(echo_ctrl.disable(INFRA_SERVICE_NAME)?.contains("disable"));
        assert!(echo_ctrl.status(INFRA_SERVICE_NAME)?.contains("is-active"));
        assert!(echo_ctrl
            .logs(INFRA_SERVICE_NAME, 50, false)?
            .contains("50"));
        assert!(echo_ctrl.logs(INFRA_SERVICE_NAME, 10, true)?.contains("-f"));

        let true_ctrl = SystemdController::with_binaries("true", "true");
        let empty_status = handle_status(&true_ctrl, &EnvSource::new())?;
        assert!(empty_status.contains("\"serviceState\":\"active\""));

        let fail_ctrl = SystemdController::with_binaries("false", "false");
        assert!(fail_ctrl.start(INFRA_SERVICE_NAME).is_err());
        let missing = SystemdController::run_cmd("/nonexistent-oneuptime-binary-xyz", &[]);
        assert!(missing.is_err());

        // Uninstall gracefully records skipped stop/disable when systemctl fails
        let dir = tempfile::tempdir()?;
        let env = EnvSource::from_pairs([(
            "ONEUPTIME_AGENT_CONFIG_PATH",
            dir.path().join("missing.json").display().to_string(),
        )]);
        let u = handle_uninstall(&fail_ctrl, &env)?;
        assert!(u.contains("skipped"));
        Ok(())
    }

    #[tokio::test]
    async fn execute_cli_rejects_empty_collector_in_daemon_and_run(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let ctrl = MockController::default();
        let reg = test_registry();
        let (_tx, rx) = watch::channel(true);
        assert!(execute_cli(
            ["oneuptime-agent", "--collector", ""],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());
        assert!(execute_cli(
            ["oneuptime-agent", "run", "--collector", ""],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());

        // Invalid proxy URL triggers build_http_client error in run_daemon
        assert!(execute_cli(
            [
                "oneuptime-agent",
                "--no-health-server",
                "--collector",
                "host"
            ],
            EnvSource::from_pairs([("HTTPS_PROXY", "://bad proxy")]),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());

        // Port conflict triggers health bind error
        let occupied = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let port = occupied.local_addr()?.port().to_string();
        assert!(execute_cli(
            [
                "oneuptime-agent",
                "--collector",
                "host",
                "--health-host",
                "127.0.0.1",
                "--health-port",
                &port,
            ],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());
        drop(occupied);

        // Unregistered collector triggers run_selected error
        assert!(execute_cli(
            [
                "oneuptime-agent",
                "--no-health-server",
                "--collector",
                "proxmox",
            ],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx,
        )
        .await
        .is_err());

        // Exercise derived Debug impls on CLI structs & test helpers
        for argv in [
            vec!["oneuptime-agent", "start"],
            vec!["oneuptime-agent", "run", "--collector", "host"],
            vec!["oneuptime-agent", "logs", "-n", "10"],
            vec![
                "oneuptime-agent",
                "configure",
                "--secret-key",
                "k",
                "--oneuptime-url",
                "https://x",
            ],
        ] {
            let parsed = AgentCli::try_parse_from(argv)?;
            assert!(!format!("{parsed:?}").is_empty());
        }
        assert!(!format!("{ctrl:?}").is_empty());
        assert!(!format!("{:?}", IdleCollector { name: "host" }).is_empty());
        Ok(())
    }

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn check_config_reports_an_invalid_health_port() -> TestResult {
        let err = run_agent_cli(
            ["oneuptime-agent", "--check-config"],
            &EnvSource::from_pairs([("HEALTH_PORT", "http")]),
        )
        .err()
        .ok_or("a HEALTH_PORT that is not a number is refused")?;
        assert!(err.contains("HEALTH_PORT"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn unknown_flags_are_rejected() -> TestResult {
        let (_tx, rx) = watch::channel(true);
        let err = execute_cli(
            ["oneuptime-agent", "--bogus"],
            EnvSource::new(),
            &MockController::default(),
            &test_registry(),
            rx,
        )
        .await
        .err()
        .ok_or("an unknown flag is refused")?;
        assert!(err.contains("--bogus"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn configure_reports_a_config_path_it_cannot_write() -> TestResult {
        let file = tempfile::NamedTempFile::new()?;
        let below_file = file.path().join("config.json");
        let (_tx, rx) = watch::channel(true);
        let err = execute_cli(
            [
                "oneuptime-agent",
                "configure",
                "--secret-key",
                "k",
                "--oneuptime-url",
                "https://oneuptime.com",
            ],
            EnvSource::from_pairs([(
                "ONEUPTIME_AGENT_CONFIG_PATH",
                below_file.display().to_string(),
            )]),
            &MockController::default(),
            &test_registry(),
            rx,
        )
        .await
        .err()
        .ok_or("a config path below a regular file cannot be written")?;
        assert!(err.starts_with("config I/O error"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn uninstall_reports_a_config_path_it_cannot_remove() -> TestResult {
        // The config path names a directory, which is not removed as a file.
        let dir = tempfile::tempdir()?;
        let ctrl = MockController::default();
        let (_tx, rx) = watch::channel(true);
        let err = execute_cli(
            ["oneuptime-agent", "uninstall"],
            EnvSource::from_pairs([(
                "ONEUPTIME_AGENT_CONFIG_PATH",
                dir.path().display().to_string(),
            )]),
            &ctrl,
            &test_registry(),
            rx,
        )
        .await
        .err()
        .ok_or("a directory is not removed as a config file")?;
        assert!(err.starts_with("config I/O error"), "{err}");
        // The service was still stopped and disabled first.
        assert_eq!(ctrl.calls.load(Ordering::Relaxed), 2);
        Ok(())
    }

    #[tokio::test]
    async fn daemon_reports_an_invalid_health_port() -> TestResult {
        let (_tx, rx) = watch::channel(true);
        let err = execute_cli(
            ["oneuptime-agent", "--collector", "host"],
            EnvSource::from_pairs([("HEALTH_PORT", "http")]),
            &MockController::default(),
            &test_registry(),
            rx,
        )
        .await
        .err()
        .ok_or("a HEALTH_PORT that is not a number is refused")?;
        assert!(err.contains("HEALTH_PORT"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn daemon_reports_an_unusable_retry_wal_dir() -> TestResult {
        let file = tempfile::NamedTempFile::new()?;
        let (_tx, rx) = watch::channel(true);
        let err = execute_cli(
            [
                "oneuptime-agent",
                "--no-health-server",
                "--collector",
                "host",
            ],
            EnvSource::from_pairs([(
                "ONEUPTIME_AGENT_WAL_DIR",
                file.path().join("wal").display().to_string(),
            )]),
            &MockController::default(),
            &test_registry(),
            rx,
        )
        .await
        .err()
        .ok_or("a WAL dir below a regular file cannot be opened")?;
        assert!(err.contains("failed to open OTLP retry WAL"), "{err}");
        Ok(())
    }

    #[tokio::test]
    async fn resource_ai_subcommands_expose_openstack_policy_and_guard() -> TestResult {
        let (_tx, rx) = watch::channel(true);
        let ctrl = MockController::default();
        let reg = test_registry();

        // routes
        let routes_json = execute_cli(
            ["oneuptime-agent", "resource-ai", "routes"],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .ok_or("routes output missing")?;
        let routes: Vec<serde_json::Value> = serde_json::from_str(&routes_json)?;
        assert!(routes.len() > 30);
        assert!(routes
            .iter()
            .any(|r| r["command"] == "compute service list" && r["service"] == "compute"));

        // evaluate
        let eval_json = execute_cli(
            [
                "oneuptime-agent",
                "resource-ai",
                "evaluate",
                "--resource-type",
                "openstack",
                "--",
                "openstack",
                "compute",
                "service",
                "list",
            ],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .ok_or("evaluate output missing")?;
        let eval: serde_json::Value = serde_json::from_str(&eval_json)?;
        assert_eq!(eval["tier"], "Read");

        // dry-run-command
        let dry_json = execute_cli(
            [
                "oneuptime-agent",
                "resource-ai",
                "dry-run-command",
                "--command",
                "openstack compute service set --enable compute-01 nova-compute",
            ],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .ok_or("dry-run output missing")?;
        let dry: serde_json::Value = serde_json::from_str(&dry_json)?;
        assert_eq!(
            dry["dryRunCommand"],
            "openstack dry-run compute service set --enable compute-01 nova-compute"
        );

        // auto-exec ladder for server evacuate always requires human approval
        let auto_json = execute_cli(
            [
                "oneuptime-agent",
                "resource-ai",
                "auto-exec",
                "--bypass-approval",
                "--allowlist",
                "openstack server evacuate 11111111-1111-4111-8111-111111111111",
                "--command",
                "openstack server evacuate 11111111-1111-4111-8111-111111111111",
            ],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .ok_or("auto-exec output missing")?;
        let auto: serde_json::Value = serde_json::from_str(&auto_json)?;
        assert_eq!(auto["verdict"], "RequiresApproval");
        assert_eq!(auto["requiresHuman"], true);

        // exec --prepare-only refuses writes when ONEUPTIME_AI_ALLOW_WRITES is unset
        let exec_json = execute_cli(
            [
                "oneuptime-agent",
                "resource-ai",
                "exec",
                "--prepare-only",
                "--origin",
                "AiRemediation",
                "--tier",
                "SafeWrite",
                "--",
                "openstack",
                "compute",
                "service",
                "set",
                "--enable",
                "compute-01",
                "nova-compute",
            ],
            EnvSource::from_pairs([
                ("ONEUPTIME_AI_AGENT_RESOURCE_TYPE", "openstack"),
                ("OPENSTACK_CLOUD_NAME", "rig"),
            ]),
            &ctrl,
            &reg,
            rx,
        )
        .await?
        .ok_or("exec output missing")?;
        let exec_val: serde_json::Value = serde_json::from_str(&exec_json)?;
        assert_eq!(exec_val["allowWrites"], false);
        assert!(exec_val["refusal"].is_string());
        Ok(())
    }
}
