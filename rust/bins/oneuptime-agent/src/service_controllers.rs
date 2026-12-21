//! Cross-platform service controllers and init script renderers.

use super::*;
use ou_agent::config::resolve_log_path;
use ou_config::escape::escape_xml;
use ou_config::EnvSource;
use std::fs::{self};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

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
pub(crate) fn set_executable_mode(path: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("failed to chmod 0755 '{}': {e}", path.display()))
}

#[cfg(not(unix))]
pub(crate) fn set_executable_mode(_path: &Path) -> Result<(), String> {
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
    let exe = escape_xml(&exec_path.display().to_string());
    let log = escape_xml(&log_path.display().to_string());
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
    pub(crate) systemctl_bin: String,
    pub(crate) journalctl_bin: String,
    pub(crate) unit_dir: PathBuf,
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

    pub(crate) fn run_cmd(program: &str, args: &[&str]) -> Result<String, String> {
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

    pub(crate) fn stream_cmd(program: &str, args: &[&str]) -> Result<String, String> {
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
    pub(crate) launchctl_bin: String,
    pub(crate) plist_dir: PathBuf,
    pub(crate) log_path: PathBuf,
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
    pub(crate) rc_service_bin: String,
    pub(crate) rc_update_bin: String,
    pub(crate) init_dir: PathBuf,
    pub(crate) log_path: PathBuf,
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
    pub(crate) init_dir: PathBuf,
    pub(crate) update_rcd_bin: String,
    pub(crate) chkconfig_bin: String,
    pub(crate) log_path: PathBuf,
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

    pub(crate) fn run_script(&self, service: &str, action: &str) -> Result<String, String> {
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
    pub(crate) service_bin: String,
    pub(crate) sysrc_bin: String,
    pub(crate) rc_dir: PathBuf,
    pub(crate) log_path: PathBuf,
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
    pub(crate) rcctl_bin: String,
    pub(crate) rc_dir: PathBuf,
    pub(crate) log_path: PathBuf,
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
    pub(crate) reason: String,
    pub(crate) leftovers: SystemdController,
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

    pub(crate) fn refuse(&self) -> Result<String, String> {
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
pub(crate) fn default_service_controller(env: &EnvSource) -> Box<dyn ServiceController> {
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

#[cfg(test)]
mod launchd_plist_tests {
    use super::*;

    #[test]
    fn render_launchd_plist_escapes_xml_special_characters_in_paths() {
        let exe = Path::new("/Library/R&D/<agent>/bin/oneuptime-agent");
        let log = Path::new("/var/log/oneuptime&ops/<err>\"'log.txt");
        let rendered = render_launchd_plist(exe, log);

        assert!(rendered
            .contains("<string>/Library/R&amp;D/&lt;agent&gt;/bin/oneuptime-agent</string>"));
        assert!(rendered.contains(
            "<string>/var/log/oneuptime&amp;ops/&lt;err&gt;&quot;&apos;log.txt</string>"
        ));
        assert!(!rendered.contains("R&D"));
        assert!(!rendered.contains("<agent>"));
        assert!(!rendered.contains("<err>"));
    }
}
