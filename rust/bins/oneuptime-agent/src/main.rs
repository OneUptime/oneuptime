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
    parse_collector_list, resolve_log_path, resolved_agent_version, AgentRuntimeConfig,
    CollectorKind, HostConfigFile, SUPPORTED_COLLECTORS,
};
use ou_agent::framework::{build_http_client_with_proxy, CollectorContext, CollectorRegistry};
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
use serde_json::json;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
#[cfg(not(test))]
use std::process::ExitCode;
use std::process::{Command, Stdio};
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
static HOST_LOG_FILE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();

/// The console, and the host agent's log file once there is one.
#[cfg(not(test))]
#[derive(Debug)]
struct ConsoleAndLogFile;

#[cfg(not(test))]
impl Write for ConsoleAndLogFile {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Some(path) = HOST_LOG_FILE.get() {
            // A log file that cannot be written must not stop the agent.
            let _ = append_rotated_log_bytes(path, bytes, MAX_LOG_FILE_BYTES);
        }
        std::io::stdout().write_all(bytes)?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        std::io::stdout().flush()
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

/// Abstraction over OS service management (`systemd`, `OpenRC`, `SysV`,
/// FreeBSD `rc.d`, OpenBSD `rc.d`/`rcctl`, `launchd`, Windows SCM)
/// so every subcommand is deterministically unit-testable without root privileges.
pub trait ServiceController: Send + Sync + std::fmt::Debug {
    /// Whether the agent can run as a service on this system: an error says
    /// why not, naming the system, and what the agent runs on. `configure`
    /// and `start` ask before they read or change anything.
    fn check_supported(&self) -> Result<(), String> {
        Ok(())
    }
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String>;
    fn enable(&self, service: &str) -> Result<String, String>;
    fn start(&self, service: &str) -> Result<String, String>;
    fn stop(&self, service: &str) -> Result<String, String>;
    fn restart(&self, service: &str) -> Result<String, String>;
    fn disable(&self, service: &str) -> Result<String, String>;
    fn uninstall(&self, service: &str) -> Result<String, String>;
    fn status(&self, service: &str) -> Result<String, String>;
    fn logs(&self, service: &str, lines: usize, follow: bool) -> Result<String, String>;
}

/// Renders the systemd unit file matching Go `kardianos/service` (`RestartSec=120s`,
/// `WantedBy=multi-user.target`, `ExecStart="<exe>" run`).
pub fn render_systemd_unit(exec_path: &Path) -> String {
    let exe = exec_path.display();
    format!(
        "[Unit]\n\
Description=The OneUptime Infrastructure Agent is a lightweight, open-source agent that collects system metrics and sends them to the OneUptime platform.\n\
After=network-online.target\n\
Wants=network-online.target\n\
\n\
[Service]\n\
Type=simple\n\
ExecStart=\"{exe}\" run\n\
Restart=always\n\
RestartSec=120s\n\
\n\
[Install]\n\
WantedBy=multi-user.target\n"
    )
}

/// Converts a hyphenated service name into a valid BSD `rc.subr` identifier
/// (`oneuptime-infrastructure-agent` -> `oneuptime_infrastructure_agent`).
pub fn bsd_rc_service_name(service: &str) -> String {
    service.replace('-', "_")
}

#[cfg(unix)]
fn set_executable_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("failed to chmod 0755 '{}': {e}", path.display()))
}

#[cfg(not(unix))]
fn set_executable_mode(_path: &Path) -> Result<(), String> {
    Ok(())
}

/// Renders an OpenRC `/etc/init.d/oneuptime-infrastructure-agent` script
/// (Alpine Linux, Gentoo, Artix) with `supervise-daemon` restart parity
/// (`respawn_delay=120`, matching systemd `RestartSec=120s`).
pub fn render_openrc_script(exec_path: &Path) -> String {
    let exe = exec_path.display();
    format!(
        "#!/sbin/openrc-run\n\
\n\
name=\"{INFRA_SERVICE_NAME}\"\n\
description=\"The OneUptime Infrastructure Agent is a lightweight, open-source agent that collects system metrics and sends them to the OneUptime platform.\"\n\
command=\"{exe}\"\n\
command_args=\"run\"\n\
command_background=\"yes\"\n\
pidfile=\"/run/${{RC_SVCNAME}}.pid\"\n\
supervisor=\"supervise-daemon\"\n\
respawn_delay=120\n\
respawn_max=0\n\
\n\
depend() {{\n\
\tneed net\n\
\tafter firewall\n\
}}\n"
    )
}

/// Renders a POSIX/LSB SysV `/etc/init.d/oneuptime-infrastructure-agent` script
/// for non-systemd, non-OpenRC Linux distributions (Devuan, Slackware, SysV Debian).
pub fn render_sysv_script(service: &str, exec_path: &Path) -> String {
    let exe = exec_path.display();
    format!(
        "#!/bin/sh\n\
### BEGIN INIT INFO\n\
# Provides:          {service}\n\
# Required-Start:    $network $remote_fs $syslog\n\
# Required-Stop:     $network $remote_fs $syslog\n\
# Default-Start:     2 3 4 5\n\
# Default-Stop:      0 1 6\n\
# Short-Description: OneUptime Infrastructure Agent\n\
# Description:       The OneUptime Infrastructure Agent collects system metrics and sends them to OneUptime.\n\
### END INIT INFO\n\
\n\
NAME=\"{service}\"\n\
DAEMON=\"{exe}\"\n\
PIDFILE=\"/var/run/${{NAME}}.pid\"\n\
\n\
is_running() {{\n\
\t[ -f \"$PIDFILE\" ] && kill -0 \"$(cat \"$PIDFILE\")\" 2>/dev/null\n\
}}\n\
\n\
case \"$1\" in\n\
\tstart)\n\
\t\tif is_running; then\n\
\t\t\techo \"$NAME is already running\"\n\
\t\t\texit 0\n\
\t\tfi\n\
\t\tnohup \"$DAEMON\" run >/dev/null 2>&1 &\n\
\t\techo $! > \"$PIDFILE\"\n\
\t\t;;\n\
\tstop)\n\
\t\tif is_running; then\n\
\t\t\tkill \"$(cat \"$PIDFILE\")\" 2>/dev/null || true\n\
\t\t\trm -f \"$PIDFILE\"\n\
\t\tfi\n\
\t\t;;\n\
\trestart)\n\
\t\t\"$0\" stop\n\
\t\t\"$0\" start\n\
\t\t;;\n\
\tstatus)\n\
\t\tif is_running; then\n\
\t\t\techo \"$NAME is running\"\n\
\t\t\texit 0\n\
\t\telse\n\
\t\t\techo \"$NAME is stopped\"\n\
\t\t\texit 3\n\
\t\tfi\n\
\t\t;;\n\
\t*)\n\
\t\techo \"Usage: $0 {{start|stop|restart|status}}\" >&2\n\
\t\texit 2\n\
\t\t;;\n\
esac\n\
exit 0\n"
    )
}

/// Renders a FreeBSD `/usr/local/etc/rc.d/oneuptime_infrastructure_agent` script
/// using `/etc/rc.subr` and `/usr/sbin/daemon -f -r -R 120` (automatic restart
/// after 120 seconds, matching systemd `RestartSec=120s`).
pub fn render_freebsd_rc_script(service: &str, exec_path: &Path) -> String {
    let rc_name = bsd_rc_service_name(service);
    let exe = exec_path.display();
    format!(
        "#!/bin/sh\n\
# PROVIDE: {rc_name}\n\
# REQUIRE: NETWORKING\n\
# KEYWORD: shutdown\n\
\n\
. /etc/rc.subr\n\
\n\
name=\"{rc_name}\"\n\
rcvar=\"${{name}}_enable\"\n\
pidfile=\"/var/run/${{name}}.pid\"\n\
procname=\"{exe}\"\n\
command=\"/usr/sbin/daemon\"\n\
command_args=\"-f -r -R 120 -p ${{pidfile}} \\\"{exe}\\\" run\"\n\
\n\
load_rc_config \"$name\"\n\
: \"${{{rc_name}_enable:=NO}}\"\n\
run_rc_command \"$1\"\n"
    )
}

/// Renders an OpenBSD `/etc/rc.d/oneuptime_infrastructure_agent` script
/// managed via `rcctl(8)` and `/etc/rc.d/rc.subr`.
pub fn render_openbsd_rc_script(exec_path: &Path) -> String {
    let exe = exec_path.display();
    format!(
        "#!/bin/ksh\n\
\n\
daemon=\"{exe}\"\n\
daemon_flags=\"run\"\n\
\n\
. /etc/rc.d/rc.subr\n\
\n\
rc_bg=YES\n\
rc_reload=NO\n\
\n\
rc_cmd $1\n"
    )
}

/// Renders the macOS launchd plist for the `oneuptime-infrastructure-agent`
/// job. The agent writes its log file itself; launchd adds what it writes to
/// standard error before it can (a panic, an unreadable environment), and
/// drops standard output, which repeats the log.
pub fn render_launchd_plist(exec_path: &Path, log_path: &Path) -> String {
    let exe = exec_path.display();
    let log = log_path.display();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
<plist version=\"1.0\">\n\
<dict>\n\
  <key>Label</key>\n\
  <string>{LAUNCHD_SERVICE_LABEL}</string>\n\
  <key>ProgramArguments</key>\n\
  <array>\n\
    <string>{exe}</string>\n\
    <string>run</string>\n\
  </array>\n\
  <key>RunAtLoad</key>\n\
  <true/>\n\
  <key>KeepAlive</key>\n\
  <true/>\n\
  <key>ThrottleInterval</key>\n\
  <integer>120</integer>\n\
  <key>StandardErrorPath</key>\n\
  <string>{log}</string>\n\
</dict>\n\
</plist>\n"
    )
}

/// Production Linux `systemd` / `journalctl` controller.
#[derive(Debug)]
pub struct SystemdController {
    systemctl_bin: String,
    journalctl_bin: String,
    unit_dir: PathBuf,
}

impl Default for SystemdController {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemdController {
    /// Creates a production controller invoking `systemctl` and `journalctl`
    /// with `/etc/systemd/system` as the unit directory.
    pub fn new() -> Self {
        Self {
            systemctl_bin: "systemctl".to_string(),
            journalctl_bin: "journalctl".to_string(),
            unit_dir: PathBuf::from("/etc/systemd/system"),
        }
    }

    /// Builds a controller honoring optional test/deployment env overrides.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            systemctl_bin: env
                .get_non_empty("ONEUPTIME_AGENT_SYSTEMCTL_BIN")
                .unwrap_or_else(|| "systemctl".to_string()),
            journalctl_bin: env
                .get_non_empty("ONEUPTIME_AGENT_JOURNALCTL_BIN")
                .unwrap_or_else(|| "journalctl".to_string()),
            unit_dir: env
                .get_non_empty("ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/etc/systemd/system")),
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
            unit_dir: PathBuf::from("/etc/systemd/system"),
        }
    }

    /// Creates a controller with custom binary paths and unit directory (for tests).
    pub fn with_binaries_and_unit_dir(
        systemctl_bin: impl Into<String>,
        journalctl_bin: impl Into<String>,
        unit_dir: impl Into<PathBuf>,
    ) -> Self {
        Self {
            systemctl_bin: systemctl_bin.into(),
            journalctl_bin: journalctl_bin.into(),
            unit_dir: unit_dir.into(),
        }
    }

    /// Returns the unit file path for `service`.
    pub fn unit_file_path(&self, service: &str) -> PathBuf {
        self.unit_dir.join(format!("{service}.service"))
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

    fn stream_cmd(program: &str, args: &[&str]) -> Result<String, String> {
        let status = Command::new(program)
            .args(args)
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit())
            .status()
            .map_err(|e| format!("failed to run {program}: {e}"))?;
        if status.success() {
            Ok(String::new())
        } else {
            Err(format!(
                "{program} {} failed (exit {:?})",
                args.join(" "),
                status.code()
            ))
        }
    }
}

impl ServiceController for SystemdController {
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.unit_dir).map_err(|e| {
            format!(
                "failed to create systemd unit directory '{}': {e}",
                self.unit_dir.display()
            )
        })?;
        let unit_path = self.unit_file_path(service);
        let unit_body = render_systemd_unit(exec_path);
        fs::write(&unit_path, unit_body).map_err(|e| {
            format!(
                "failed to write systemd unit '{}': {e}",
                unit_path.display()
            )
        })?;
        Self::run_cmd(&self.systemctl_bin, &["daemon-reload"])?;
        Self::run_cmd(&self.systemctl_bin, &["enable", service])?;
        Ok(unit_path.display().to_string())
    }

    fn enable(&self, service: &str) -> Result<String, String> {
        Self::run_cmd(&self.systemctl_bin, &["enable", service])
    }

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

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let _ = self.stop(service);
        let _ = self.disable(service);
        let unit_path = self.unit_file_path(service);
        let removed = if unit_path.exists() {
            fs::remove_file(&unit_path).map_err(|e| {
                format!(
                    "failed to remove systemd unit '{}': {e}",
                    unit_path.display()
                )
            })?;
            true
        } else {
            false
        };
        let _ = Self::run_cmd(&self.systemctl_bin, &["daemon-reload"]);
        Ok(if removed {
            format!("removed {}", unit_path.display())
        } else {
            "unit not present".to_string()
        })
    }

    fn status(&self, service: &str) -> Result<String, String> {
        let out = Command::new(&self.systemctl_bin)
            .args(["is-active", service])
            .output()
            .map_err(|e| format!("failed to run {}: {e}", self.systemctl_bin))?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() {
            return Ok(if stdout.is_empty() {
                "active".to_string()
            } else {
                stdout
            });
        }
        // `systemctl is-active` exits 3 for inactive/failed units; check whether the unit is installed.
        let lower = stdout.to_ascii_lowercase();
        let unit_installed = self.unit_file_path(service).exists()
            || Command::new(&self.systemctl_bin)
                .args(["show", "-p", "LoadState", "--value", service])
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .is_some_and(|ls| {
                    let s = ls.trim();
                    !s.is_empty() && !s.eq_ignore_ascii_case("not-found")
                });
        if unit_installed
            && matches!(
                lower.as_str(),
                "inactive" | "dead" | "failed" | "deactivating" | "activating"
            )
        {
            return Ok(stdout);
        }
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!(
            "{} is-active {service} failed (exit {:?}): {detail}",
            self.systemctl_bin,
            out.status.code()
        ))
    }

    fn logs(&self, service: &str, lines: usize, follow: bool) -> Result<String, String> {
        let lines_str = lines.to_string();
        let mut args = vec!["-u", service, "-n", &lines_str, "--no-pager"];
        if follow {
            args.push("-f");
            // Stream directly to stdout/stderr so `-f` displays lines live instead of hanging for EOF.
            return Self::stream_cmd(&self.journalctl_bin, &args);
        }
        Self::run_cmd(&self.journalctl_bin, &args)
    }
}

/// macOS `launchd` controller writing
/// `/Library/LaunchDaemons/oneuptime-infrastructure-agent.plist`, and
/// managing the job as the Go agent's kardianos/service did: `configure`
/// writes the plist, `start` loads the job, which runs it (`KeepAlive`), and
/// `stop` unloads it, so it stays stopped until `start` or the next boot
/// (`launchctl stop` alone would see launchd start it again).
#[derive(Debug)]
pub struct LaunchdController {
    launchctl_bin: String,
    plist_dir: PathBuf,
    log_path: PathBuf,
}

impl LaunchdController {
    /// Creates a production macOS `launchd` controller.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            launchctl_bin: env
                .get_non_empty("ONEUPTIME_AGENT_LAUNCHCTL_BIN")
                .unwrap_or_else(|| "launchctl".to_string()),
            plist_dir: env
                .get_non_empty("ONEUPTIME_AGENT_LAUNCHD_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("/Library/LaunchDaemons")),
            log_path: resolve_log_path(env),
        }
    }

    /// Creates a `launchd` controller with custom binary and plist directory (for tests).
    pub fn with_paths(
        launchctl_bin: impl Into<String>,
        plist_dir: impl Into<PathBuf>,
        log_path: impl Into<PathBuf>,
    ) -> Self {
        Self {
            launchctl_bin: launchctl_bin.into(),
            plist_dir: plist_dir.into(),
            log_path: log_path.into(),
        }
    }

    /// Returns the launchd plist file path.
    pub fn plist_path(&self) -> PathBuf {
        self.plist_dir
            .join(format!("{LAUNCHD_SERVICE_LABEL}.plist"))
    }
}

impl ServiceController for LaunchdController {
    // Writes the job's plist; `start` loads it. A job loaded already keeps
    // running what it was loaded with until it is unloaded (`stop`).
    fn install(&self, _service: &str, exec_path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.plist_dir).map_err(|e| {
            format!(
                "failed to create launchd directory '{}': {e}",
                self.plist_dir.display()
            )
        })?;
        let plist = self.plist_path();
        fs::write(&plist, render_launchd_plist(exec_path, &self.log_path))
            .map_err(|e| format!("failed to write launchd plist '{}': {e}", plist.display()))?;
        Ok(plist.display().to_string())
    }

    // Loads the job, which runs it, and has launchd load it at every boot.
    // Loading a job that is loaded already changes nothing.
    fn enable(&self, _service: &str) -> Result<String, String> {
        let plist = self.plist_path();
        if !plist.exists() {
            return Err(format!(
                "launchd plist '{}' not present: run 'oneuptime-infrastructure-agent configure' first",
                plist.display()
            ));
        }
        let plist_str = plist.display().to_string();
        SystemdController::run_cmd(&self.launchctl_bin, &["load", "-w", &plist_str])
    }

    // `start` loads the job first (`enable`); this starts a loaded job that
    // is not running, and fails for a job that is not loaded.
    fn start(&self, _service: &str) -> Result<String, String> {
        SystemdController::run_cmd(&self.launchctl_bin, &["start", LAUNCHD_SERVICE_LABEL])
    }

    fn stop(&self, _service: &str) -> Result<String, String> {
        let plist_str = self.plist_path().display().to_string();
        SystemdController::run_cmd(&self.launchctl_bin, &["unload", &plist_str])
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        let _ = self.stop(service);
        self.enable(service)?;
        self.start(service)
    }

    fn disable(&self, _service: &str) -> Result<String, String> {
        let plist_str = self.plist_path().display().to_string();
        SystemdController::run_cmd(&self.launchctl_bin, &["unload", "-w", &plist_str])
    }

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let _ = self.disable(service);
        let plist = self.plist_path();
        if plist.exists() {
            fs::remove_file(&plist).map_err(|e| {
                format!("failed to remove launchd plist '{}': {e}", plist.display())
            })?;
            Ok(format!("removed {}", plist.display()))
        } else {
            Ok("plist not present".to_string())
        }
    }

    // Running when launchd lists the job with a PID; stopped when it lists it
    // without one, or does not know it while its plist is there (unloaded by
    // `stop`); not installed otherwise.
    fn status(&self, _service: &str) -> Result<String, String> {
        match SystemdController::run_cmd(&self.launchctl_bin, &["list", LAUNCHD_SERVICE_LABEL]) {
            Ok(out) if out.contains("\"PID\"") || out.contains("PID =") => Ok("active".to_string()),
            Ok(_) => Ok("inactive".to_string()),
            Err(_) if self.plist_path().exists() => Ok("inactive".to_string()),
            Err(err) => Err(format!(
                "the {LAUNCHD_SERVICE_LABEL} launchd job is not installed: run 'oneuptime-infrastructure-agent configure' first ({err})"
            )),
        }
    }

    fn logs(&self, _service: &str, lines: usize, _follow: bool) -> Result<String, String> {
        if self.log_path.exists() {
            read_log_file_tail(&self.log_path, lines)
        } else {
            Err(format!("No log file found at {}", self.log_path.display()))
        }
    }
}

/// Linux OpenRC service controller (Alpine Linux, Gentoo, Artix).
#[derive(Debug)]
pub struct OpenRcController {
    rc_service_bin: String,
    rc_update_bin: String,
    init_dir: PathBuf,
    log_path: PathBuf,
}

impl OpenRcController {
    /// Builds an OpenRC controller honoring test/deployment env overrides.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            rc_service_bin: env
                .get_non_empty("ONEUPTIME_AGENT_RC_SERVICE_BIN")
                .unwrap_or_else(|| "rc-service".to_string()),
            rc_update_bin: env
                .get_non_empty("ONEUPTIME_AGENT_RC_UPDATE_BIN")
                .unwrap_or_else(|| "rc-update".to_string()),
            init_dir: env
                .get_non_empty("ONEUPTIME_AGENT_OPENRC_INIT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(SYSV_INIT_DIR)),
            log_path: resolve_log_path(env),
        }
    }

    /// Returns the OpenRC init script path for `service`.
    pub fn script_path(&self, service: &str) -> PathBuf {
        self.init_dir.join(service)
    }
}

impl ServiceController for OpenRcController {
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.init_dir).map_err(|e| {
            format!(
                "failed to create OpenRC init directory '{}': {e}",
                self.init_dir.display()
            )
        })?;
        let script = self.script_path(service);
        fs::write(&script, render_openrc_script(exec_path))
            .map_err(|e| format!("failed to write OpenRC script '{}': {e}", script.display()))?;
        set_executable_mode(&script)?;
        SystemdController::run_cmd(&self.rc_update_bin, &["add", service, "default"])?;
        Ok(script.display().to_string())
    }

    fn enable(&self, service: &str) -> Result<String, String> {
        SystemdController::run_cmd(&self.rc_update_bin, &["add", service, "default"])
    }

    fn start(&self, service: &str) -> Result<String, String> {
        SystemdController::run_cmd(&self.rc_service_bin, &[service, "start"])
    }

    fn stop(&self, service: &str) -> Result<String, String> {
        SystemdController::run_cmd(&self.rc_service_bin, &[service, "stop"])
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        SystemdController::run_cmd(&self.rc_service_bin, &[service, "restart"])
    }

    fn disable(&self, service: &str) -> Result<String, String> {
        SystemdController::run_cmd(&self.rc_update_bin, &["del", service, "default"])
    }

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let _ = self.stop(service);
        let _ = self.disable(service);
        let script = self.script_path(service);
        if script.exists() {
            fs::remove_file(&script).map_err(|e| {
                format!("failed to remove OpenRC script '{}': {e}", script.display())
            })?;
            Ok(format!("removed {}", script.display()))
        } else {
            Ok("service script not present".to_string())
        }
    }

    fn status(&self, service: &str) -> Result<String, String> {
        let out = Command::new(&self.rc_service_bin)
            .args([service, "status"])
            .output()
            .map_err(|e| format!("failed to run {}: {e}", self.rc_service_bin))?;
        if out.status.success() {
            return Ok("active".to_string());
        }
        if self.script_path(service).exists() {
            return Ok("inactive".to_string());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!(
            "the {service} OpenRC service is not installed: run 'oneuptime-infrastructure-agent configure' first ({detail})"
        ))
    }

    fn logs(&self, _service: &str, lines: usize, _follow: bool) -> Result<String, String> {
        if self.log_path.exists() {
            read_log_file_tail(&self.log_path, lines)
        } else {
            Err(format!("No log file found at {}", self.log_path.display()))
        }
    }
}

/// Linux SysV init service controller (Devuan, Slackware, SysV Debian/Ubuntu).
#[derive(Debug)]
pub struct SysVController {
    init_dir: PathBuf,
    update_rcd_bin: String,
    chkconfig_bin: String,
    log_path: PathBuf,
}

impl SysVController {
    /// Builds a SysV init controller honoring test/deployment env overrides.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            init_dir: env
                .get_non_empty("ONEUPTIME_AGENT_SYSV_INIT_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(SYSV_INIT_DIR)),
            update_rcd_bin: env
                .get_non_empty("ONEUPTIME_AGENT_SYSV_UPDATE_RCD_BIN")
                .unwrap_or_else(|| "update-rc.d".to_string()),
            chkconfig_bin: env
                .get_non_empty("ONEUPTIME_AGENT_SYSV_CHKCONFIG_BIN")
                .unwrap_or_else(|| "chkconfig".to_string()),
            log_path: resolve_log_path(env),
        }
    }

    /// Returns the SysV init script path for `service`.
    pub fn script_path(&self, service: &str) -> PathBuf {
        self.init_dir.join(service)
    }

    fn run_script(&self, service: &str, action: &str) -> Result<String, String> {
        let script = self.script_path(service);
        if !script.exists() {
            return Err(format!(
                "SysV init script '{}' not present: run 'oneuptime-infrastructure-agent configure' first",
                script.display()
            ));
        }
        let script_str = script.display().to_string();
        SystemdController::run_cmd(&script_str, &[action])
    }
}

impl ServiceController for SysVController {
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.init_dir).map_err(|e| {
            format!(
                "failed to create SysV init directory '{}': {e}",
                self.init_dir.display()
            )
        })?;
        let script = self.script_path(service);
        fs::write(&script, render_sysv_script(service, exec_path))
            .map_err(|e| format!("failed to write SysV script '{}': {e}", script.display()))?;
        set_executable_mode(&script)?;
        if SystemdController::run_cmd(&self.update_rcd_bin, &[service, "defaults"]).is_err() {
            let _ = SystemdController::run_cmd(&self.chkconfig_bin, &["--add", service]);
        }
        Ok(script.display().to_string())
    }

    fn enable(&self, service: &str) -> Result<String, String> {
        let script = self.script_path(service);
        if !script.exists() {
            return Err(format!(
                "SysV init script '{}' not present: run 'oneuptime-infrastructure-agent configure' first",
                script.display()
            ));
        }
        if let Ok(out) = SystemdController::run_cmd(&self.update_rcd_bin, &[service, "defaults"]) {
            return Ok(out);
        }
        if let Ok(out) = SystemdController::run_cmd(&self.chkconfig_bin, &[service, "on"]) {
            return Ok(out);
        }
        Ok(script.display().to_string())
    }

    fn start(&self, service: &str) -> Result<String, String> {
        self.run_script(service, "start")
    }

    fn stop(&self, service: &str) -> Result<String, String> {
        self.run_script(service, "stop")
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        self.run_script(service, "restart")
    }

    fn disable(&self, service: &str) -> Result<String, String> {
        if let Ok(out) =
            SystemdController::run_cmd(&self.update_rcd_bin, &["-f", service, "remove"])
        {
            return Ok(out);
        }
        if let Ok(out) = SystemdController::run_cmd(&self.chkconfig_bin, &[service, "off"]) {
            return Ok(out);
        }
        Ok("disabled".to_string())
    }

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let _ = self.stop(service);
        let _ = self.disable(service);
        let script = self.script_path(service);
        if script.exists() {
            fs::remove_file(&script)
                .map_err(|e| format!("failed to remove SysV script '{}': {e}", script.display()))?;
            Ok(format!("removed {}", script.display()))
        } else {
            Ok("service script not present".to_string())
        }
    }

    fn status(&self, service: &str) -> Result<String, String> {
        let script = self.script_path(service);
        if !script.exists() {
            return Err(format!(
                "the {service} SysV service is not installed: run 'oneuptime-infrastructure-agent configure' first"
            ));
        }
        let out = Command::new(&script)
            .arg("status")
            .output()
            .map_err(|e| format!("failed to run '{}': {e}", script.display()))?;
        if out.status.success() {
            Ok("active".to_string())
        } else {
            Ok("inactive".to_string())
        }
    }

    fn logs(&self, _service: &str, lines: usize, _follow: bool) -> Result<String, String> {
        if self.log_path.exists() {
            read_log_file_tail(&self.log_path, lines)
        } else {
            Err(format!("No log file found at {}", self.log_path.display()))
        }
    }
}

/// FreeBSD `rc.d` service controller (`sysrc(8)` + `service(8)`).
#[derive(Debug)]
pub struct FreeBsdRcController {
    service_bin: String,
    sysrc_bin: String,
    rc_dir: PathBuf,
    log_path: PathBuf,
}

impl FreeBsdRcController {
    /// Builds a FreeBSD `rc.d` controller honoring test/deployment env overrides.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            service_bin: env
                .get_non_empty("ONEUPTIME_AGENT_FREEBSD_SERVICE_BIN")
                .unwrap_or_else(|| "service".to_string()),
            sysrc_bin: env
                .get_non_empty("ONEUPTIME_AGENT_FREEBSD_SYSRC_BIN")
                .unwrap_or_else(|| "sysrc".to_string()),
            rc_dir: env
                .get_non_empty("ONEUPTIME_AGENT_FREEBSD_RC_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(FREEBSD_RC_DIR)),
            log_path: resolve_log_path(env),
        }
    }

    /// Returns the FreeBSD rc.d script path for `service`.
    pub fn script_path(&self, service: &str) -> PathBuf {
        self.rc_dir.join(bsd_rc_service_name(service))
    }
}

impl ServiceController for FreeBsdRcController {
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.rc_dir).map_err(|e| {
            format!(
                "failed to create FreeBSD rc.d directory '{}': {e}",
                self.rc_dir.display()
            )
        })?;
        let script = self.script_path(service);
        fs::write(&script, render_freebsd_rc_script(service, exec_path)).map_err(|e| {
            format!(
                "failed to write FreeBSD rc.d script '{}': {e}",
                script.display()
            )
        })?;
        set_executable_mode(&script)?;
        self.enable(service)?;
        Ok(script.display().to_string())
    }

    fn enable(&self, service: &str) -> Result<String, String> {
        let setting = format!("{}_enable=YES", bsd_rc_service_name(service));
        SystemdController::run_cmd(&self.sysrc_bin, &[&setting])
    }

    fn start(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.service_bin, &[&rc_name, "start"])
    }

    fn stop(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.service_bin, &[&rc_name, "stop"])
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.service_bin, &[&rc_name, "restart"])
    }

    fn disable(&self, service: &str) -> Result<String, String> {
        let setting = format!("{}_enable=NO", bsd_rc_service_name(service));
        SystemdController::run_cmd(&self.sysrc_bin, &[&setting])
    }

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let _ = self.stop(service);
        let _ = self.disable(service);
        let script = self.script_path(service);
        if script.exists() {
            fs::remove_file(&script).map_err(|e| {
                format!(
                    "failed to remove FreeBSD rc.d script '{}': {e}",
                    script.display()
                )
            })?;
            Ok(format!("removed {}", script.display()))
        } else {
            Ok("rc.d script not present".to_string())
        }
    }

    fn status(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        let out = Command::new(&self.service_bin)
            .args([&rc_name, "status"])
            .output()
            .map_err(|e| format!("failed to run {}: {e}", self.service_bin))?;
        if out.status.success() {
            return Ok("active".to_string());
        }
        if self.script_path(service).exists() {
            return Ok("inactive".to_string());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!(
            "the {rc_name} FreeBSD service is not installed: run 'oneuptime-infrastructure-agent configure' first ({detail})"
        ))
    }

    fn logs(&self, _service: &str, lines: usize, _follow: bool) -> Result<String, String> {
        if self.log_path.exists() {
            read_log_file_tail(&self.log_path, lines)
        } else {
            Err(format!("No log file found at {}", self.log_path.display()))
        }
    }
}

/// OpenBSD `rc.d` service controller (`rcctl(8)`).
#[derive(Debug)]
pub struct OpenBsdRcController {
    rcctl_bin: String,
    rc_dir: PathBuf,
    log_path: PathBuf,
}

impl OpenBsdRcController {
    /// Builds an OpenBSD `rcctl` controller honoring test/deployment env overrides.
    pub fn from_env(env: &EnvSource) -> Self {
        Self {
            rcctl_bin: env
                .get_non_empty("ONEUPTIME_AGENT_OPENBSD_RCCTL_BIN")
                .unwrap_or_else(|| "rcctl".to_string()),
            rc_dir: env
                .get_non_empty("ONEUPTIME_AGENT_OPENBSD_RC_DIR")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(OPENBSD_RC_DIR)),
            log_path: resolve_log_path(env),
        }
    }

    /// Returns the OpenBSD rc.d script path for `service`.
    pub fn script_path(&self, service: &str) -> PathBuf {
        self.rc_dir.join(bsd_rc_service_name(service))
    }
}

impl ServiceController for OpenBsdRcController {
    fn install(&self, service: &str, exec_path: &Path) -> Result<String, String> {
        fs::create_dir_all(&self.rc_dir).map_err(|e| {
            format!(
                "failed to create OpenBSD rc.d directory '{}': {e}",
                self.rc_dir.display()
            )
        })?;
        let script = self.script_path(service);
        fs::write(&script, render_openbsd_rc_script(exec_path)).map_err(|e| {
            format!(
                "failed to write OpenBSD rc.d script '{}': {e}",
                script.display()
            )
        })?;
        set_executable_mode(&script)?;
        self.enable(service)?;
        Ok(script.display().to_string())
    }

    fn enable(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.rcctl_bin, &["enable", &rc_name])
    }

    fn start(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.rcctl_bin, &["start", &rc_name])
    }

    fn stop(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.rcctl_bin, &["stop", &rc_name])
    }

    fn restart(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.rcctl_bin, &["restart", &rc_name])
    }

    fn disable(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        SystemdController::run_cmd(&self.rcctl_bin, &["disable", &rc_name])
    }

    fn uninstall(&self, service: &str) -> Result<String, String> {
        let _ = self.stop(service);
        let _ = self.disable(service);
        let script = self.script_path(service);
        if script.exists() {
            fs::remove_file(&script).map_err(|e| {
                format!(
                    "failed to remove OpenBSD rc.d script '{}': {e}",
                    script.display()
                )
            })?;
            Ok(format!("removed {}", script.display()))
        } else {
            Ok("rc.d script not present".to_string())
        }
    }

    fn status(&self, service: &str) -> Result<String, String> {
        let rc_name = bsd_rc_service_name(service);
        let out = Command::new(&self.rcctl_bin)
            .args(["check", &rc_name])
            .output()
            .map_err(|e| format!("failed to run {}: {e}", self.rcctl_bin))?;
        if out.status.success() {
            return Ok("active".to_string());
        }
        if self.script_path(service).exists() {
            return Ok("inactive".to_string());
        }
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let detail = if !stderr.is_empty() { stderr } else { stdout };
        Err(format!(
            "the {rc_name} OpenBSD service is not installed: run 'oneuptime-infrastructure-agent configure' first ({detail})"
        ))
    }

    fn logs(&self, _service: &str, lines: usize, _follow: bool) -> Result<String, String> {
        if self.log_path.exists() {
            read_log_file_tail(&self.log_path, lines)
        } else {
            Err(format!("No log file found at {}", self.log_path.display()))
        }
    }
}

/// The name os-release(5) content gives its system: `PRETTY_NAME`, such as
/// "Alpine Linux v3.20", or else `NAME`.
pub fn os_release_name(content: &str) -> Option<String> {
    let value = |key: &str| {
        content
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| name.trim() == key)
            .map(|(_, value)| {
                value
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim()
                    .to_string()
            })
            .filter(|value| !value.is_empty())
    };
    value("PRETTY_NAME").or_else(|| value("NAME"))
}

/// This system's name, from the first os-release file there is, or Android,
/// which has none (Termux) and sets `ANDROID_ROOT` for every program.
pub fn system_name(env: &EnvSource) -> Option<String> {
    let files: Vec<PathBuf> = match env.get_non_empty("ONEUPTIME_AGENT_OS_RELEASE") {
        Some(file) => vec![PathBuf::from(file)],
        None => OS_RELEASE_FILES.iter().map(PathBuf::from).collect(),
    };
    files
        .iter()
        .find_map(|file| fs::read_to_string(file).ok())
        .and_then(|content| os_release_name(&content))
        .or_else(|| {
            env.get_non_empty("ANDROID_ROOT")
                .map(|_| "Android".to_string())
        })
}

/// What the agent says on a system it cannot run as a service on: why,
/// naming the system, what it runs on, and where the docs say more. `os` is
/// the system's kind (`std::env::consts::OS`), and `name` its own name.
pub fn unsupported_system_message(os: &str, name: Option<&str>) -> String {
    let why = if os == "linux" {
        let system = name.map_or_else(
            || "This system".to_string(),
            |name| format!("This system ({name})"),
        );
        format!(
            "{system} does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here."
        )
    } else {
        format!(
            "The OneUptime infrastructure agent cannot run as a service on {}.",
            name.unwrap_or(os)
        )
    };
    format!(
        "{why} The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see {SUPPORTED_SYSTEMS_DOCS_URL}"
    )
}

/// The service controller of a system the agent cannot run as a service on:
/// a Linux that does not run systemd (Alpine Linux, Termux, a container), or
/// a system of another kind the agent was built for from source. Every
/// service command says so (#14712): `configure` used to save the
/// configuration and write a systemd unit, and then fail with `failed to run
/// systemctl`. `uninstall` still removes what such a `configure` left.
#[derive(Debug)]
pub struct UnsupportedSystemController {
    reason: String,
    leftovers: SystemdController,
}

impl UnsupportedSystemController {
    /// A controller whose every command fails with `reason`, and whose
    /// `uninstall` removes the systemd unit that `leftovers` names.
    pub fn new(reason: impl Into<String>, leftovers: SystemdController) -> Self {
        Self {
            reason: reason.into(),
            leftovers,
        }
    }

    fn refuse(&self) -> Result<String, String> {
        Err(self.reason.clone())
    }
}

impl ServiceController for UnsupportedSystemController {
    fn check_supported(&self) -> Result<(), String> {
        Err(self.reason.clone())
    }

    fn install(&self, _service: &str, _exec_path: &Path) -> Result<String, String> {
        self.refuse()
    }

    fn enable(&self, _service: &str) -> Result<String, String> {
        self.refuse()
    }

    fn start(&self, _service: &str) -> Result<String, String> {
        self.refuse()
    }

    fn stop(&self, _service: &str) -> Result<String, String> {
        self.refuse()
    }

    fn restart(&self, _service: &str) -> Result<String, String> {
        self.refuse()
    }

    fn disable(&self, _service: &str) -> Result<String, String> {
        self.refuse()
    }

    // There is no service to stop or disable; the unit file an earlier
    // `configure` wrote is removed, if it is there.
    fn uninstall(&self, service: &str) -> Result<String, String> {
        self.leftovers.uninstall(service)
    }

    fn status(&self, _service: &str) -> Result<String, String> {
        self.refuse()
    }

    fn logs(&self, _service: &str, _lines: usize, _follow: bool) -> Result<String, String> {
        self.refuse()
    }
}

/// The service controller of a system that is neither macOS nor Windows, of
/// kind `os`:
/// - FreeBSD: [`FreeBsdRcController`] (`rc.d` + `sysrc` + `service`);
/// - OpenBSD: [`OpenBsdRcController`] (`rc.d` + `rcctl`);
/// - Linux: [`SystemdController`] when systemd runs, else [`OpenRcController`]
///   when OpenRC runs (Alpine Linux, Gentoo, Artix), else [`SysVController`]
///   when SysV init scripts are present (excluding Android/Termux);
/// - anything else (Termux, a minimal container without an init system, or an
///   unsupported OS): [`UnsupportedSystemController`] (#14712, #14713).
pub fn unix_service_controller(env: &EnvSource, os: &str) -> Box<dyn ServiceController> {
    if os == "freebsd" {
        return Box::new(FreeBsdRcController::from_env(env));
    }
    if os == "openbsd" {
        return Box::new(OpenBsdRcController::from_env(env));
    }
    let systemd = SystemdController::from_env(env);
    if os == "linux" {
        let systemd_runtime = env
            .get_non_empty("ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR")
            .map_or_else(|| PathBuf::from(SYSTEMD_RUNTIME_DIR), PathBuf::from);
        if systemd_runtime.is_dir() {
            return Box::new(systemd);
        }
        let openrc_runtime = env
            .get_non_empty("ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR")
            .map_or_else(|| PathBuf::from(OPENRC_RUNTIME_DIR), PathBuf::from);
        let openrc_run = env
            .get_non_empty("ONEUPTIME_AGENT_OPENRC_RUN_BIN")
            .map_or_else(|| PathBuf::from(OPENRC_RUN_BIN), PathBuf::from);
        if openrc_runtime.is_dir() || openrc_run.is_file() {
            return Box::new(OpenRcController::from_env(env));
        }
        if env.get_non_empty("ANDROID_ROOT").is_none() {
            let sysv_dir = env
                .get_non_empty("ONEUPTIME_AGENT_SYSV_INIT_DIR")
                .map_or_else(|| PathBuf::from(SYSV_INIT_DIR), PathBuf::from);
            if sysv_dir.is_dir() {
                return Box::new(SysVController::from_env(env));
            }
        }
    }
    Box::new(UnsupportedSystemController::new(
        unsupported_system_message(os, system_name(env).as_deref()),
        systemd,
    ))
}

/// Returns the platform-appropriate [`ServiceController`] for the host OS.
#[cfg(not(test))]
fn default_service_controller(env: &EnvSource) -> Box<dyn ServiceController> {
    #[cfg(target_os = "macos")]
    {
        Box::new(LaunchdController::from_env(env))
    }
    #[cfg(target_os = "windows")]
    {
        Box::new(windows_service_host::WindowsServiceController::from_env(
            env,
        ))
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    {
        unix_service_controller(env, std::env::consts::OS)
    }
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
async fn follow_log_file(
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
        "healthBind": format!("{}:{}", runtime.health_host, runtime.health_port),
        "configPath": config_path.display().to_string(),
        "logPath": resolve_log_path(env).display().to_string(),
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

fn handle_configure(
    args: &ConfigureArgs,
    controller: &dyn ServiceController,
    env: &EnvSource,
) -> Result<String, String> {
    // Before anything is saved: on a system without systemd, `configure`
    // used to save config.json and write a systemd unit, then fail (#14712).
    controller.check_supported()?;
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

fn handle_start(controller: &dyn ServiceController, env: &EnvSource) -> Result<String, String> {
    // Not "run configure" on a system where `configure` cannot install it.
    controller.check_supported()?;
    let path = HostConfigFile::resolve_path(env);
    let cfg = HostConfigFile::load_from_path(&path).map_err(|_| {
        "Service configuration not found. Please run 'oneuptime-infrastructure-agent configure' to configure the service.".to_string()
    })?;
    cfg.validate().map_err(|_| {
        "Service configuration not found or is incomplete. Please run 'oneuptime-infrastructure-agent configure' to configure the service.".to_string()
    })?;
    // Ensure service stays enabled across reboots even after an in-place reconfigure.
    let _ = controller.enable(INFRA_SERVICE_NAME);
    let msg = controller.start(INFRA_SERVICE_NAME)?;
    Ok(json!({ "service": INFRA_SERVICE_NAME, "action": "start", "output": msg }).to_string())
}

fn handle_status(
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
        Err(_) => json!({
            "present": false,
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

fn handle_uninstall(controller: &dyn ServiceController, env: &EnvSource) -> Result<String, String> {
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
    otlp_cfg.max_retries = runtime.export_max_retries;

    // The shared client first: it rejects a bad proxy, leaving the exporter (which
    // builds its client from the same proxy) to fail only on its retry WAL.
    let http = build_http_client_with_proxy(
        runtime.http_proxy.as_deref(),
        runtime.https_proxy.as_deref(),
        runtime.no_proxy.as_deref(),
        Duration::from_secs(30),
        true,
    )
    .map_err(|e| e.to_string())?;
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
fn main() -> ExitCode {
    // Started by Windows' service manager, `run` must connect to it before
    // anything else (#14469); started from a console, it runs as a command.
    #[cfg(windows)]
    if let Some(exit_code) = windows_service_host::run_if_started_by_service_manager() {
        return exit_code;
    }

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stdout()))
        .with_writer(|| ConsoleAndLogFile)
        .try_init();

    match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(run_command()),
        Err(err) => {
            eprintln!("cannot start the agent's runtime: {err}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the command line's command, stopping a daemon at Ctrl-C or SIGTERM.
#[cfg(not(test))]
async fn run_command() -> ExitCode {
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
            println!("{out}");
            ExitCode::SUCCESS
        }
        Ok(None) => ExitCode::SUCCESS,
        Err(err) => {
            if let Some((name, _)) = &logged_as {
                log(format!("{name} failed: {err}"));
            }
            error!(error = %err, "oneuptime-agent failed");
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

/// The service command `args` run, which writes its result to the agent's
/// log: not `run` (the daemon logs for itself), `logs` or `resource-ai`.
#[cfg(not(test))]
fn service_command_name(args: &[OsString]) -> Option<&'static str> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_agent::framework::{AgentResult, Collector};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Debug, Default)]
    struct MockController {
        calls: AtomicUsize,
        fail_status: bool,
        stopped_status: bool,
    }

    impl ServiceController for MockController {
        fn install(&self, _service: &str, _exec_path: &Path) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("/etc/systemd/system/oneuptime-infrastructure-agent.service".to_string())
        }

        fn enable(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("enabled".to_string())
        }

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

        fn uninstall(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            Ok("uninstalled".to_string())
        }

        fn status(&self, _service: &str) -> Result<String, String> {
            self.calls.fetch_add(1, Ordering::Relaxed);
            if self.fail_status {
                Err("not installed".to_string())
            } else if self.stopped_status {
                Ok("inactive".to_string())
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

        // Valid configure writes config.json, installs service, and prints documented message
        let cfg_human = execute_cli(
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
        .await?
        .unwrap_or_default();
        assert_eq!(
            cfg_human,
            "Service installed. Run the service using 'oneuptime-infrastructure-agent start'"
        );
        assert!(cfg_path.exists());

        // --json mode prints masked secret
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
                "--json",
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

        // Status prints documented human text by default, and JSON with --json
        let status_human = execute_cli(
            ["oneuptime-agent", "status"],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert_eq!(status_human, "Service is running");

        let stopped_ctrl = MockController {
            calls: AtomicUsize::new(0),
            fail_status: false,
            stopped_status: true,
        };
        let status_stopped = execute_cli(
            ["oneuptime-agent", "status"],
            env.clone(),
            &stopped_ctrl,
            &reg,
            rx.clone(),
        )
        .await?
        .unwrap_or_default();
        assert_eq!(status_stopped, "Service is stopped");

        let status_out = execute_cli(
            ["oneuptime-agent", "status", "--json"],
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
        let logs_env = EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                cfg_path.display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_LOG_PATH",
                dir.path().join("no-such-agent.log").display().to_string(),
            ),
        ]);
        let logs_out = execute_cli(
            ["oneuptime-agent", "logs", "-n", "25", "-f"],
            logs_env,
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

        // Uninstall stops, disables, removes unit, and deletes config.json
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

        // Start fails cleanly without config.json
        assert!(execute_cli(
            ["oneuptime-agent", "start"],
            env.clone(),
            &ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());

        // Failing status exits with error (non-zero when service does not exist)
        let fail_ctrl = MockController {
            calls: AtomicUsize::new(0),
            fail_status: true,
            stopped_status: false,
        };
        assert!(execute_cli(
            ["oneuptime-agent", "status"],
            env.clone(),
            &fail_ctrl,
            &reg,
            rx.clone(),
        )
        .await
        .is_err());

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
        let unit_dir = tempfile::tempdir()?;
        let echo_ctrl =
            SystemdController::with_binaries_and_unit_dir("echo", "echo", unit_dir.path());
        let installed =
            echo_ctrl.install(INFRA_SERVICE_NAME, Path::new("/usr/bin/oneuptime-agent"))?;
        let unit_path = echo_ctrl.unit_file_path(INFRA_SERVICE_NAME);
        assert_eq!(installed, unit_path.display().to_string());
        let unit_text = fs::read_to_string(&unit_path)?;
        assert!(unit_text.contains("ExecStart=\"/usr/bin/oneuptime-agent\" run"));
        assert!(unit_text.contains("RestartSec=120s"));
        assert!(unit_text.contains("WantedBy=multi-user.target"));

        assert!(echo_ctrl.enable(INFRA_SERVICE_NAME)?.contains("enable"));
        assert!(echo_ctrl.start(INFRA_SERVICE_NAME)?.contains("start"));
        assert!(echo_ctrl.stop(INFRA_SERVICE_NAME)?.contains("stop"));
        assert!(echo_ctrl.restart(INFRA_SERVICE_NAME)?.contains("restart"));
        assert!(echo_ctrl.disable(INFRA_SERVICE_NAME)?.contains("disable"));
        assert!(echo_ctrl.status(INFRA_SERVICE_NAME)?.contains("is-active"));
        assert!(echo_ctrl
            .logs(INFRA_SERVICE_NAME, 50, false)?
            .contains("50"));
        // Follow mode streams directly (returns empty Ok when command succeeds)
        assert!(echo_ctrl.logs(INFRA_SERVICE_NAME, 10, true).is_ok());

        // Uninstall removes the unit file
        let removed_msg = echo_ctrl.uninstall(INFRA_SERVICE_NAME)?;
        assert!(removed_msg.contains("removed"));
        assert!(!unit_path.exists());

        let true_ctrl = SystemdController::with_binaries("true", "true");
        let empty_status =
            handle_status(&StatusArgs { json: true }, &true_ctrl, &EnvSource::new())?;
        assert!(empty_status.contains("\"serviceState\":\"active\""));

        let fail_ctrl =
            SystemdController::with_binaries_and_unit_dir("false", "false", unit_dir.path());
        assert!(fail_ctrl.start(INFRA_SERVICE_NAME).is_err());
        let missing = SystemdController::run_cmd("/nonexistent-oneuptime-binary-xyz", &[]);
        assert!(missing.is_err());

        // Uninstall succeeds gracefully even when systemctl fails and unit is absent
        let dir = tempfile::tempdir()?;
        let env = EnvSource::from_pairs([(
            "ONEUPTIME_AGENT_CONFIG_PATH",
            dir.path().join("missing.json").display().to_string(),
        )]);
        let u = handle_uninstall(&fail_ctrl, &env)?;
        assert!(u.contains("unit not present"));

        // LaunchdController exercises install/uninstall/status
        let plist_dir = tempfile::tempdir()?;
        let log_file = plist_dir.path().join("agent.log");
        append_rotated_log_line(&log_file, "first line", 64)?;
        append_rotated_log_line(&log_file, "second line", 64)?;
        assert!(read_log_file_tail(&log_file, 1)?.contains("second line"));
        let launchd = LaunchdController::with_paths("echo", plist_dir.path(), &log_file);
        launchd.install(
            INFRA_SERVICE_NAME,
            Path::new("/usr/local/bin/oneuptime-agent"),
        )?;
        assert!(launchd.plist_path().exists());
        let plist_text = fs::read_to_string(launchd.plist_path())?;
        assert!(plist_text.contains(LAUNCHD_SERVICE_LABEL));
        assert!(plist_text.contains("<integer>120</integer>"));
        assert!(launchd
            .logs(INFRA_SERVICE_NAME, 5, false)?
            .contains("first line"));
        launchd.uninstall(INFRA_SERVICE_NAME)?;
        assert!(!launchd.plist_path().exists());

        // Rotation triggers when size exceeds max_bytes
        let rot_log = plist_dir.path().join("rot.log");
        append_rotated_log_line(&rot_log, &"x".repeat(40), 32)?;
        append_rotated_log_line(&rot_log, "after-rotate", 32)?;
        assert!(PathBuf::from(format!("{}.1", rot_log.display())).exists());
        assert_eq!(read_log_file_tail(&rot_log, 10)?, "after-rotate");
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
        // The service uninstall ran before config removal failed.
        assert_eq!(ctrl.calls.load(Ordering::Relaxed), 1);
        Ok(())
    }

    #[tokio::test]
    async fn host_collector_starts_without_binding_health_port_by_default() -> TestResult {
        let ctrl = MockController::default();
        let reg = test_registry();
        // Even if default port 13133 is unavailable or unset, standalone `--collector host`
        // does not bind any health listener by default.
        let (tx, rx) = watch::channel(false);
        let run_fut = execute_cli(
            ["oneuptime-agent", "--collector", "host"],
            EnvSource::new(),
            &ctrl,
            &reg,
            rx,
        );
        let stopper = async {
            tokio::time::sleep(Duration::from_millis(30)).await;
            let _ = tx.send(true);
        };
        let (res, ()) = tokio::join!(run_fut, stopper);
        assert!(res.is_ok(), "{res:?}");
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

    /// A `launchctl` that records each call in `calls` and answers `list`
    /// as launchd does for a job it runs (`running`), knows without a
    /// process (`loaded`) or does not know (anything else: exit 113).
    #[cfg(unix)]
    fn fake_launchctl(dir: &Path, job: &str) -> Result<(PathBuf, PathBuf), std::io::Error> {
        use std::os::unix::fs::PermissionsExt;
        let calls = dir.join("calls");
        let program = dir.join("launchctl");
        fs::write(
            &program,
            format!(
                "#!/bin/sh\n\
echo \"$*\" >> '{calls}'\n\
if [ \"$1\" = list ]; then\n\
  case '{job}' in\n\
    running) printf '{{\\n\\t\"PID\" = 4242;\\n\\t\"Label\" = \"%s\";\\n}};\\n' \"$2\" ;;\n\
    loaded) printf '{{\\n\\t\"LastExitStatus\" = 0;\\n\\t\"Label\" = \"%s\";\\n}};\\n' \"$2\" ;;\n\
    *) echo 'Could not find service \"'\"$2\"'\" in domain for port' >&2; exit 113 ;;\n\
  esac\n\
fi\n",
                calls = calls.display()
            ),
        )?;
        fs::set_permissions(&program, fs::Permissions::from_mode(0o755))?;
        Ok((program, calls))
    }

    /// The Go agent's launchd job: its label and plist, `configure` writing
    /// the plist only, `start` loading it, `stop` unloading it (`launchctl
    /// stop` would see launchd start the KeepAlive job again), and `status`
    /// reading an unloaded job's plist as a stopped agent.
    #[cfg(unix)]
    #[test]
    fn launchd_controller_manages_the_go_agents_job() -> TestResult {
        assert_eq!(LAUNCHD_SERVICE_LABEL, "oneuptime-infrastructure-agent");
        let dir = tempfile::tempdir()?;
        let plist_dir = dir.path().join("LaunchDaemons");
        let log = dir.path().join("agent.log");
        let plist = plist_dir.join("oneuptime-infrastructure-agent.plist");
        let plist_arg = plist.display().to_string();

        for (job, expected) in [("running", "active"), ("loaded", "inactive")] {
            let (launchctl, _) = fake_launchctl(dir.path(), job)?;
            let ctrl =
                LaunchdController::with_paths(launchctl.display().to_string(), &plist_dir, &log);
            assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, expected);
        }

        let (launchctl, calls) = fake_launchctl(dir.path(), "unknown")?;
        let ctrl = LaunchdController::with_paths(launchctl.display().to_string(), &plist_dir, &log);
        let not_installed = ctrl.status(INFRA_SERVICE_NAME);
        assert!(
            matches!(&not_installed, Err(e) if e.contains("not installed")),
            "{not_installed:?}"
        );
        assert!(ctrl.enable(INFRA_SERVICE_NAME).is_err());
        fs::remove_file(&calls)?;

        assert_eq!(
            ctrl.install(
                INFRA_SERVICE_NAME,
                Path::new("/usr/local/bin/oneuptime-infrastructure-agent")
            )?,
            plist_arg
        );
        let text = fs::read_to_string(&plist)?;
        assert!(text.contains("<string>oneuptime-infrastructure-agent</string>"));
        assert!(text.contains(
            "<string>/usr/local/bin/oneuptime-infrastructure-agent</string>\n<string>run</string>"
        ));
        assert!(text.contains("<key>KeepAlive</key>\n<true/>"));
        // configure loads nothing: start does.
        assert!(!calls.exists());
        // Unloaded by stop, with the plist in place: stopped.
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");

        ctrl.enable(INFRA_SERVICE_NAME)?;
        ctrl.start(INFRA_SERVICE_NAME)?;
        ctrl.stop(INFRA_SERVICE_NAME)?;
        ctrl.restart(INFRA_SERVICE_NAME)?;
        ctrl.uninstall(INFRA_SERVICE_NAME)?;
        assert!(!plist.exists());
        let recorded = fs::read_to_string(&calls)?;
        assert_eq!(
            recorded.lines().collect::<Vec<_>>(),
            [
                format!("list {LAUNCHD_SERVICE_LABEL}"),
                format!("load -w {plist_arg}"),
                format!("start {LAUNCHD_SERVICE_LABEL}"),
                format!("unload {plist_arg}"),
                format!("unload {plist_arg}"),
                format!("load -w {plist_arg}"),
                format!("start {LAUNCHD_SERVICE_LABEL}"),
                format!("unload -w {plist_arg}"),
            ]
        );
        Ok(())
    }

    /// What the service commands say on a Linux system with no supported init system
    /// (neither systemd, OpenRC, nor SysV init).
    const ON_NO_INIT_LINUX: &str = "This system (Minimal Linux) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems";

    /// The service commands' isolated environment where systemd, OpenRC, and SysV
    /// probes all point inside `dir` rather than the host filesystem.
    fn isolated_linux_env(dir: &Path, systemd: bool) -> Result<EnvSource, std::io::Error> {
        let runtime_dir = dir.join("run-systemd-system");
        if systemd {
            fs::create_dir_all(&runtime_dir)?;
        }
        let os_release = dir.join("os-release");
        fs::write(
            &os_release,
            "NAME=\"Minimal Linux\"\nID=minimal\nPRETTY_NAME=\"Minimal Linux\"\n",
        )?;
        let systemctl = if systemd {
            "echo".to_string()
        } else {
            dir.join("no-systemctl").display().to_string()
        };
        Ok(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                dir.join("config.json").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_LOG_PATH",
                dir.join("agent.log").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_SYSTEMD_UNIT_DIR",
                dir.join("systemd").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_SYSTEMD_RUNTIME_DIR",
                runtime_dir.display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR",
                dir.join("no-run-openrc").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_OPENRC_RUN_BIN",
                dir.join("no-openrc-run").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_SYSV_INIT_DIR",
                dir.join("no-sysv-init-d").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_OS_RELEASE",
                os_release.display().to_string(),
            ),
            ("ONEUPTIME_AGENT_SYSTEMCTL_BIN", systemctl.clone()),
            ("ONEUPTIME_AGENT_JOURNALCTL_BIN", systemctl),
        ]))
    }

    const CONFIGURE: [&str; 6] = [
        "oneuptime-agent",
        "configure",
        "--secret-key",
        "super-secret-key",
        "--oneuptime-url",
        "https://oneuptime.com",
    ];

    #[tokio::test]
    async fn configure_on_a_linux_without_any_init_system_says_so_and_saves_nothing() -> TestResult
    {
        let dir = tempfile::tempdir()?;
        let env = isolated_linux_env(dir.path(), false)?;
        let ctrl = unix_service_controller(&env, "linux");
        let reg = test_registry();
        let (_tx, rx) = watch::channel(true);

        assert_eq!(ctrl.check_supported(), Err(ON_NO_INIT_LINUX.to_string()));
        let configured = execute_cli(CONFIGURE, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await;
        assert_eq!(configured, Err(ON_NO_INIT_LINUX.to_string()));
        // No configuration saved, no unit written, not even the unit's folder made.
        assert!(!dir.path().join("config.json").exists());
        assert!(!dir.path().join("systemd").exists());
        // `configure --json`, and `configure` with a key missing, say the same.
        let mut json = CONFIGURE.to_vec();
        json.push("--json");
        let mut no_key = CONFIGURE.to_vec();
        no_key[3] = "";
        for argv in [json, no_key] {
            let out = execute_cli(argv, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await;
            assert_eq!(out, Err(ON_NO_INIT_LINUX.to_string()));
        }

        // `start` says so too, not "run configure", and so does every other
        // command that would ask the init system.
        for command in ["start", "stop", "restart", "status", "logs"] {
            let out = execute_cli(
                ["oneuptime-agent", command],
                env.clone(),
                ctrl.as_ref(),
                &reg,
                rx.clone(),
            )
            .await;
            assert_eq!(out, Err(ON_NO_INIT_LINUX.to_string()), "{command}");
        }
        assert!(!dir.path().join("config.json").exists());
        assert!(!dir.path().join("systemd").exists());
        assert!(!dir.path().join("agent.log").exists());
        Ok(())
    }

    #[tokio::test]
    async fn uninstall_on_a_linux_without_init_removes_what_an_earlier_configure_left() -> TestResult
    {
        let dir = tempfile::tempdir()?;
        let env = isolated_linux_env(dir.path(), false)?;
        let ctrl = unix_service_controller(&env, "linux");
        let (_tx, rx) = watch::channel(true);
        // What `configure` left there before it said the system is not
        // supported: the configuration, and a unit no systemd reads.
        let config = dir.path().join("config.json");
        HostConfigFile {
            secret_key: "super-secret-key".to_string(),
            oneuptime_url: "https://oneuptime.com".to_string(),
            ..HostConfigFile::default()
        }
        .save_to_path(&config)?;
        let unit = dir
            .path()
            .join("systemd")
            .join(format!("{INFRA_SERVICE_NAME}.service"));
        fs::create_dir_all(dir.path().join("systemd"))?;
        fs::write(
            &unit,
            render_systemd_unit(Path::new("/usr/local/bin/oneuptime-infrastructure-agent")),
        )?;

        let out = execute_cli(
            ["oneuptime-agent", "uninstall"],
            env,
            ctrl.as_ref(),
            &test_registry(),
            rx,
        )
        .await?
        .unwrap_or_default();
        let report: serde_json::Value = serde_json::from_str(&out)?;
        assert_eq!(report["status"], "uninstalled");
        assert_eq!(report["configRemoved"], true);
        assert_eq!(
            report["serviceUninstall"],
            format!("removed {}", unit.display())
        );
        assert!(!config.exists());
        assert!(!unit.exists());
        Ok(())
    }

    #[tokio::test]
    async fn configure_where_systemd_runs_installs_the_service_as_before() -> TestResult {
        let dir = tempfile::tempdir()?;
        let env = isolated_linux_env(dir.path(), true)?;
        let ctrl = unix_service_controller(&env, "linux");
        let (_tx, rx) = watch::channel(true);

        assert_eq!(ctrl.check_supported(), Ok(()));
        let out = execute_cli(CONFIGURE, env, ctrl.as_ref(), &test_registry(), rx).await?;
        assert_eq!(
            out.as_deref(),
            Some("Service installed. Run the service using 'oneuptime-infrastructure-agent start'")
        );
        assert!(dir.path().join("config.json").exists());
        let unit = fs::read_to_string(
            dir.path()
                .join("systemd")
                .join(format!("{INFRA_SERVICE_NAME}.service")),
        )?;
        assert!(unit.contains("WantedBy=multi-user.target"), "{unit}");
        Ok(())
    }

    #[cfg(unix)]
    fn write_recording_script(path: &Path, calls: &Path, body: &str) -> Result<(), std::io::Error> {
        use std::os::unix::fs::PermissionsExt;
        fs::write(
            path,
            format!(
                "#!/bin/sh\necho \"$0 $*\" >> '{}'\n{body}\n",
                calls.display()
            ),
        )?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn openrc_controller_manages_alpine_linux_service_lifecycle() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let openrc_run_dir = dir.path().join("run-openrc");
        let init_dir = dir.path().join("etc-init-d");
        let calls = dir.path().join("calls");
        let rc_service = dir.path().join("rc-service");
        let rc_update = dir.path().join("rc-update");
        let state = dir.path().join("running");
        fs::create_dir_all(&openrc_run_dir)?;

        write_recording_script(
            &rc_service,
            &calls,
            &format!(
                "case \"$2\" in\n\
                 start|restart) touch '{}' ;;\n\
                 stop) rm -f '{}' ;;\n\
                 status) [ -f '{}' ] && exit 0 || exit 3 ;;\n\
                 esac",
                state.display(),
                state.display(),
                state.display()
            ),
        )?;
        write_recording_script(&rc_update, &calls, "exit 0")?;

        let mut env = isolated_linux_env(dir.path(), false)?;
        env.set(
            "ONEUPTIME_AGENT_OPENRC_RUNTIME_DIR",
            openrc_run_dir.display().to_string(),
        );
        env.set(
            "ONEUPTIME_AGENT_OPENRC_INIT_DIR",
            init_dir.display().to_string(),
        );
        env.set(
            "ONEUPTIME_AGENT_RC_SERVICE_BIN",
            rc_service.display().to_string(),
        );
        env.set(
            "ONEUPTIME_AGENT_RC_UPDATE_BIN",
            rc_update.display().to_string(),
        );

        let ctrl = unix_service_controller(&env, "linux");
        assert_eq!(ctrl.check_supported(), Ok(()));
        let reg = test_registry();
        let (_tx, rx) = watch::channel(true);

        // Before configure, status reports not installed.
        assert!(ctrl.status(INFRA_SERVICE_NAME).is_err());

        // configure writes executable OpenRC script and adds to default runlevel.
        let out = execute_cli(CONFIGURE, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await?;
        assert_eq!(
            out.as_deref(),
            Some("Service installed. Run the service using 'oneuptime-infrastructure-agent start'")
        );
        let script = init_dir.join(INFRA_SERVICE_NAME);
        assert!(script.exists());
        assert_eq!(fs::metadata(&script)?.permissions().mode() & 0o111, 0o111);
        let body = fs::read_to_string(&script)?;
        assert!(body.starts_with("#!/sbin/openrc-run\n"), "{body}");
        assert!(body.contains("supervisor=\"supervise-daemon\""), "{body}");
        assert!(body.contains("respawn_delay=120"), "{body}");

        // Stopped before start, active after start, stopped after stop, active after restart.
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
        execute_cli(
            ["oneuptime-agent", "start"],
            env.clone(),
            ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await?;
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "active");
        execute_cli(
            ["oneuptime-agent", "stop"],
            env.clone(),
            ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await?;
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
        execute_cli(
            ["oneuptime-agent", "restart"],
            env.clone(),
            ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await?;
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "active");

        // uninstall stops, removes from default runlevel, deletes init script & config.json.
        execute_cli(
            ["oneuptime-agent", "uninstall"],
            env,
            ctrl.as_ref(),
            &reg,
            rx,
        )
        .await?;
        assert!(!script.exists());
        assert!(!dir.path().join("config.json").exists());
        let log = fs::read_to_string(&calls)?;
        assert!(
            log.contains("add oneuptime-infrastructure-agent default"),
            "{log}"
        );
        assert!(
            log.contains("del oneuptime-infrastructure-agent default"),
            "{log}"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn sysv_controller_manages_non_systemd_linux_service_lifecycle() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let init_dir = dir.path().join("etc-init-d");
        let calls = dir.path().join("calls");
        let update_rcd = dir.path().join("update-rc.d");
        fs::create_dir_all(&init_dir)?;
        write_recording_script(&update_rcd, &calls, "exit 0")?;

        let mut env = isolated_linux_env(dir.path(), false)?;
        env.set(
            "ONEUPTIME_AGENT_SYSV_INIT_DIR",
            init_dir.display().to_string(),
        );
        env.set(
            "ONEUPTIME_AGENT_SYSV_UPDATE_RCD_BIN",
            update_rcd.display().to_string(),
        );

        let ctrl = unix_service_controller(&env, "linux");
        assert_eq!(ctrl.check_supported(), Ok(()));
        let reg = test_registry();
        let (_tx, rx) = watch::channel(true);

        assert!(ctrl.status(INFRA_SERVICE_NAME).is_err());
        execute_cli(CONFIGURE, env.clone(), ctrl.as_ref(), &reg, rx.clone()).await?;
        let script = init_dir.join(INFRA_SERVICE_NAME);
        assert!(script.exists());
        assert_eq!(fs::metadata(&script)?.permissions().mode() & 0o111, 0o111);
        let body = fs::read_to_string(&script)?;
        assert!(body.contains("### BEGIN INIT INFO"), "{body}");
        assert!(body.contains("Provides:          oneuptime-infrastructure-agent"));

        // Replace script with a deterministic stub so status/start/stop don't touch /var/run.
        let running = dir.path().join("sysv-running");
        write_recording_script(
            &script,
            &calls,
            &format!(
                "case \"$1\" in\n\
                 start|restart) touch '{}' ;;\n\
                 stop) rm -f '{}' ;;\n\
                 status) [ -f '{}' ] && exit 0 || exit 3 ;;\n\
                 esac",
                running.display(),
                running.display(),
                running.display()
            ),
        )?;
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
        ctrl.start(INFRA_SERVICE_NAME)?;
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "active");
        ctrl.stop(INFRA_SERVICE_NAME)?;
        assert_eq!(ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
        execute_cli(
            ["oneuptime-agent", "uninstall"],
            env,
            ctrl.as_ref(),
            &reg,
            rx,
        )
        .await?;
        assert!(!script.exists());
        let log = fs::read_to_string(&calls)?;
        assert!(
            log.contains("oneuptime-infrastructure-agent defaults"),
            "{log}"
        );
        assert!(
            log.contains("-f oneuptime-infrastructure-agent remove"),
            "{log}"
        );
        Ok(())
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn freebsd_and_openbsd_rc_controllers_manage_services_end_to_end() -> TestResult {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir()?;
        let reg = test_registry();
        let (_tx, rx) = watch::channel(true);

        // --- FreeBSD rc.d + sysrc + service ---
        let fbsd_dir = dir.path().join("freebsd");
        let fbsd_rc = fbsd_dir.join("rc.d");
        let fbsd_calls = fbsd_dir.join("calls");
        let fbsd_running = fbsd_dir.join("running");
        let fbsd_service = fbsd_dir.join("service");
        let fbsd_sysrc = fbsd_dir.join("sysrc");
        fs::create_dir_all(&fbsd_dir)?;
        write_recording_script(
            &fbsd_service,
            &fbsd_calls,
            &format!(
                "case \"$2\" in\n\
                 start|restart) touch '{}' ;;\n\
                 stop) rm -f '{}' ;;\n\
                 status) [ -f '{}' ] && exit 0 || exit 1 ;;\n\
                 esac",
                fbsd_running.display(),
                fbsd_running.display(),
                fbsd_running.display()
            ),
        )?;
        write_recording_script(&fbsd_sysrc, &fbsd_calls, "exit 0")?;
        let fbsd_env = EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                fbsd_dir.join("config.json").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_LOG_PATH",
                fbsd_dir.join("agent.log").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_FREEBSD_RC_DIR",
                fbsd_rc.display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_FREEBSD_SERVICE_BIN",
                fbsd_service.display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_FREEBSD_SYSRC_BIN",
                fbsd_sysrc.display().to_string(),
            ),
        ]);
        let fbsd_ctrl = unix_service_controller(&fbsd_env, "freebsd");
        assert_eq!(fbsd_ctrl.check_supported(), Ok(()));
        execute_cli(
            CONFIGURE,
            fbsd_env.clone(),
            fbsd_ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await?;
        let fbsd_script = fbsd_rc.join("oneuptime_infrastructure_agent");
        assert!(fbsd_script.exists());
        assert_eq!(
            fs::metadata(&fbsd_script)?.permissions().mode() & 0o111,
            0o111
        );
        let fbsd_body = fs::read_to_string(&fbsd_script)?;
        assert!(fbsd_body.contains("# PROVIDE: oneuptime_infrastructure_agent"));
        assert!(fbsd_body.contains(". /etc/rc.subr"));
        assert!(fbsd_body.contains("/usr/sbin/daemon"));
        assert!(fbsd_body.contains("-r -R 120"));
        assert_eq!(fbsd_ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
        fbsd_ctrl.start(INFRA_SERVICE_NAME)?;
        assert_eq!(fbsd_ctrl.status(INFRA_SERVICE_NAME)?, "active");
        fbsd_ctrl.restart(INFRA_SERVICE_NAME)?;
        assert_eq!(fbsd_ctrl.status(INFRA_SERVICE_NAME)?, "active");
        execute_cli(
            ["oneuptime-agent", "uninstall"],
            fbsd_env,
            fbsd_ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await?;
        assert!(!fbsd_script.exists());
        let fbsd_log = fs::read_to_string(&fbsd_calls)?;
        assert!(fbsd_log.contains("oneuptime_infrastructure_agent_enable=YES"));
        assert!(fbsd_log.contains("oneuptime_infrastructure_agent_enable=NO"));

        // --- OpenBSD rc.d + rcctl ---
        let obsd_dir = dir.path().join("openbsd");
        let obsd_rc = obsd_dir.join("rc.d");
        let obsd_calls = obsd_dir.join("calls");
        let obsd_running = obsd_dir.join("running");
        let obsd_rcctl = obsd_dir.join("rcctl");
        fs::create_dir_all(&obsd_dir)?;
        write_recording_script(
            &obsd_rcctl,
            &obsd_calls,
            &format!(
                "case \"$1\" in\n\
                 start|restart) touch '{}' ;;\n\
                 stop) rm -f '{}' ;;\n\
                 check) [ -f '{}' ] && exit 0 || exit 1 ;;\n\
                 enable|disable) exit 0 ;;\n\
                 esac",
                obsd_running.display(),
                obsd_running.display(),
                obsd_running.display()
            ),
        )?;
        let obsd_env = EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                obsd_dir.join("config.json").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_LOG_PATH",
                obsd_dir.join("agent.log").display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_OPENBSD_RC_DIR",
                obsd_rc.display().to_string(),
            ),
            (
                "ONEUPTIME_AGENT_OPENBSD_RCCTL_BIN",
                obsd_rcctl.display().to_string(),
            ),
        ]);
        let obsd_ctrl = unix_service_controller(&obsd_env, "openbsd");
        assert_eq!(obsd_ctrl.check_supported(), Ok(()));
        execute_cli(
            CONFIGURE,
            obsd_env.clone(),
            obsd_ctrl.as_ref(),
            &reg,
            rx.clone(),
        )
        .await?;
        let obsd_script = obsd_rc.join("oneuptime_infrastructure_agent");
        assert!(obsd_script.exists());
        assert_eq!(
            fs::metadata(&obsd_script)?.permissions().mode() & 0o111,
            0o111
        );
        let obsd_body = fs::read_to_string(&obsd_script)?;
        assert!(obsd_body.starts_with("#!/bin/ksh\n"));
        assert!(obsd_body.contains(". /etc/rc.d/rc.subr"));
        assert!(obsd_body.contains("rc_bg=YES"));
        assert_eq!(obsd_ctrl.status(INFRA_SERVICE_NAME)?, "inactive");
        obsd_ctrl.start(INFRA_SERVICE_NAME)?;
        assert_eq!(obsd_ctrl.status(INFRA_SERVICE_NAME)?, "active");
        execute_cli(
            ["oneuptime-agent", "uninstall"],
            obsd_env,
            obsd_ctrl.as_ref(),
            &reg,
            rx,
        )
        .await?;
        assert!(!obsd_script.exists());
        let obsd_log = fs::read_to_string(&obsd_calls)?;
        assert!(obsd_log.contains("enable oneuptime_infrastructure_agent"));
        assert!(obsd_log.contains("disable oneuptime_infrastructure_agent"));
        Ok(())
    }

    #[test]
    fn another_kind_of_system_is_named_by_its_os_release_file_or_its_kind() -> TestResult {
        let dir = tempfile::tempdir()?;
        let env = isolated_linux_env(dir.path(), false)?;
        fs::write(
            dir.path().join("os-release"),
            "NAME=NetBSD\nVERSION=\"10.0\"\nPRETTY_NAME=\"NetBSD 10.0\"\n",
        )?;
        assert_eq!(
            unix_service_controller(&env, "netbsd").check_supported(),
            Err("The OneUptime infrastructure agent cannot run as a service on NetBSD 10.0. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
        );
        fs::remove_file(dir.path().join("os-release"))?;
        assert_eq!(
            unix_service_controller(&env, "netbsd").check_supported(),
            Err("The OneUptime infrastructure agent cannot run as a service on netbsd. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
        );
        assert_eq!(
            unix_service_controller(&env, "linux").check_supported(),
            Err("This system does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
        );
        // Termux: Android has no os-release file, sets ANDROID_ROOT, and must not pick SysV.
        let sysv_dir = dir.path().join("sysv-ignored-on-android");
        fs::create_dir_all(&sysv_dir)?;
        let mut termux = env.clone();
        termux.set("ANDROID_ROOT", "/system");
        termux.set(
            "ONEUPTIME_AGENT_SYSV_INIT_DIR",
            sysv_dir.display().to_string(),
        );
        assert_eq!(
            unix_service_controller(&termux, "linux").check_supported(),
            Err("This system (Android) does not run systemd, OpenRC, or SysV init, so the OneUptime infrastructure agent cannot install itself as a service here. The agent runs as a service on Linux (systemd, OpenRC, or SysV), FreeBSD, OpenBSD, macOS, and Windows: see https://oneuptime.com/docs/monitor/server-monitor#supported-systems".to_string())
        );
        Ok(())
    }

    #[test]
    fn os_release_name_is_the_pretty_name_or_else_the_name() {
        assert_eq!(
            os_release_name("NAME=\"Alpine Linux\"\nPRETTY_NAME=\"Alpine Linux v3.20\"\n")
                .as_deref(),
            Some("Alpine Linux v3.20")
        );
        assert_eq!(
            os_release_name("ID=void\nNAME='Void Linux'").as_deref(),
            Some("Void Linux")
        );
        assert_eq!(
            os_release_name("PRETTY_NAME=\"\"\nNAME=Gentoo\n").as_deref(),
            Some("Gentoo")
        );
        assert_eq!(os_release_name("# a comment\nID=custom\n"), None);
        assert_eq!(os_release_name(""), None);
    }

    #[test]
    fn the_docs_link_lands_on_the_supported_systems_section() -> TestResult {
        let page = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/App/FeatureSet/Docs/Content/en/monitor/server-monitor.md");
        let text = fs::read_to_string(page)?;
        assert_eq!(
            SUPPORTED_SYSTEMS_DOCS_URL,
            "https://oneuptime.com/docs/monitor/server-monitor#supported-systems"
        );
        assert!(text.lines().any(|line| line == "### Supported systems"));
        Ok(())
    }
}
