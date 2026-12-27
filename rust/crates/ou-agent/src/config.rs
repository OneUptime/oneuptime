//! Configuration loading, collector enumeration, and InfrastructureAgent
//! `config.json` persistence.

use ou_config::{EnvSource, EVERY_ADDRESS};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::net::IpAddr;
#[cfg(unix)]
use std::os::unix::fs::{fchown, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::process::{Command, Stdio};
use std::str::FromStr;
use thiserror::Error;
use tracing::warn;
use url::Url;
use uuid::Uuid;

/// All 10 supported modular collector names (ADR-003).
pub const SUPPORTED_COLLECTORS: &[&str] = &[
    "host",
    "docker",
    "podman",
    "docker-swarm",
    "proxmox",
    "host-ai",
    "k8s-logs",
    "k8s-cost",
    "k8s-ai",
    "resource-ai",
];

/// Environment variable overriding the host agent `config.json` path.
pub const ONEUPTIME_AGENT_CONFIG_PATH_ENV: &str = "ONEUPTIME_AGENT_CONFIG_PATH";

/// Environment variable overriding the host agent log file path.
pub const ONEUPTIME_AGENT_LOG_PATH_ENV: &str = "ONEUPTIME_AGENT_LOG_PATH";

/// System-wide `config.json` directory on Unix, used when it is writable.
const SYSTEM_CONFIG_DIR: &str = "/etc/oneuptime-infrastructure-agent";

/// System-wide log directory on Unix, used when it is writable.
const SYSTEM_LOG_DIR: &str = "/var/log/oneuptime-infrastructure-agent";

/// Default host agent log file name.
const DEFAULT_LOG_FILENAME: &str = "oneuptime-infrastructure-agent.log";

/// Errors raised while parsing or persisting agent configuration.
#[derive(Debug, Error)]
pub enum ConfigError {
    /// Required setting is missing.
    #[error("missing required configuration: {0}")]
    MissingRequired(String),
    /// Unknown collector module requested.
    #[error("unsupported collector '{0}'")]
    UnsupportedCollector(String),
    /// Invalid numeric or URL value.
    #[error("invalid configuration for {key}: {reason}")]
    InvalidValue {
        /// Key name.
        key: String,
        /// Human-readable reason.
        reason: String,
    },
    /// Filesystem I/O failure.
    #[error("config I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// JSON serialization/deserialization failure.
    #[error("config JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Strongly-typed collector modules supported by `oneuptime-agent`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum CollectorKind {
    /// Native Linux/host server monitor (replaces Go InfrastructureAgent).
    Host,
    /// Docker daemon stats & json-file log collector.
    Docker,
    /// Podman socket stats & CRI k8s-file log collector.
    Podman,
    /// Docker Swarm inventory snapshot & node/service gauge collector.
    DockerSwarm,
    /// Proxmox VE REST API cluster/node/guest/storage collector.
    Proxmox,
    /// Host AI remediation & investigation agent.
    HostAi,
    /// Kubernetes pod log tailer (replaces KubernetesLogTailer).
    K8sLogs,
    /// Kubernetes OpenCost/Kubecost allocation collector.
    K8sCost,
    /// Kubernetes AI agent with strict `KubectlArgvGuard`.
    K8sAi,
    /// Multi-resource AI agent (13 `AiResourceType` variants + Data Observability).
    ResourceAi,
}

impl CollectorKind {
    /// Canonical CLI name of the collector.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::Docker => "docker",
            Self::Podman => "podman",
            Self::DockerSwarm => "docker-swarm",
            Self::Proxmox => "proxmox",
            Self::HostAi => "host-ai",
            Self::K8sLogs => "k8s-logs",
            Self::K8sCost => "k8s-cost",
            Self::K8sAi => "k8s-ai",
            Self::ResourceAi => "resource-ai",
        }
    }

    /// Whether it goes on without a proxy whose address is not valid: the AI agents, and what
    /// else the Kubernetes agent chart runs in a pod, which would start over and over again.
    pub const fn goes_on_without_its_proxy(self) -> bool {
        matches!(
            self,
            Self::HostAi | Self::ResourceAi | Self::K8sAi | Self::K8sLogs | Self::K8sCost
        )
    }

    /// All supported collector variants in canonical order.
    pub const fn all() -> &'static [CollectorKind] {
        &[
            Self::Host,
            Self::Docker,
            Self::Podman,
            Self::DockerSwarm,
            Self::Proxmox,
            Self::HostAi,
            Self::K8sLogs,
            Self::K8sCost,
            Self::K8sAi,
            Self::ResourceAi,
        ]
    }
}

impl FromStr for CollectorKind {
    type Err = ConfigError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim() {
            "host" => Ok(Self::Host),
            "docker" => Ok(Self::Docker),
            "podman" => Ok(Self::Podman),
            "docker-swarm" => Ok(Self::DockerSwarm),
            "proxmox" => Ok(Self::Proxmox),
            "host-ai" => Ok(Self::HostAi),
            "k8s-logs" => Ok(Self::K8sLogs),
            "k8s-cost" => Ok(Self::K8sCost),
            "k8s-ai" => Ok(Self::K8sAi),
            "resource-ai" => Ok(Self::ResourceAi),
            other => Err(ConfigError::UnsupportedCollector(other.to_string())),
        }
    }
}

/// Parses a comma-separated collector list (deduplicated while preserving order).
pub fn parse_collector_list(raw: &str) -> Result<Vec<CollectorKind>, ConfigError> {
    let mut out = Vec::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let kind = CollectorKind::from_str(item)?;
        if !out.contains(&kind) {
            out.push(kind);
        }
    }
    Ok(out)
}

/// Backward-compatible `config.json` schema used by `agents/InfrastructureAgent`.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostConfigFile {
    /// Server monitor secret key.
    #[serde(default)]
    pub secret_key: String,
    /// Root OneUptime URL.
    #[serde(default)]
    pub oneuptime_url: String,
    /// Optional HTTP/HTTPS proxy URL.
    #[serde(default)]
    pub proxy_url: String,
    /// Optional proxy port.
    #[serde(default)]
    pub proxy_port: String,
    /// Optional proxy username.
    #[serde(default)]
    pub proxy_username: String,
    /// Optional proxy password.
    #[serde(default)]
    pub proxy_password: String,
}

impl std::fmt::Debug for HostConfigFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostConfigFile")
            .field(
                "secret_key",
                &if self.secret_key.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .field("oneuptime_url", &self.oneuptime_url)
            .field("proxy_url", &self.proxy_url)
            .field("proxy_port", &self.proxy_port)
            .field("proxy_username", &self.proxy_username)
            .field(
                "proxy_password",
                &if self.proxy_password.is_empty() {
                    ""
                } else {
                    "[REDACTED]"
                },
            )
            .finish()
    }
}

impl HostConfigFile {
    /// Resolves the `config.json` path, honoring `ONEUPTIME_AGENT_CONFIG_PATH`.
    ///
    /// On Linux/macOS, checks `/etc/oneuptime-infrastructure-agent` if writable,
    /// otherwise falls back to `$HOME/.oneuptime-infrastructure-agent/config.json`.
    /// On Windows, checks `%PROGRAMDATA%\oneuptime-infrastructure-agent` if writable,
    /// otherwise falls back to `%USERPROFILE%\.oneuptime-infrastructure-agent\config.json`.
    pub fn resolve_path(env: &EnvSource) -> PathBuf {
        let is_windows = cfg!(windows);
        let system_dir = default_system_config_dir(env, is_windows);
        Self::resolve_path_for_os(env, &system_dir, is_windows)
    }

    /// `resolve_path` with the system directory injected (tests use temp dirs).
    #[cfg(test)]
    fn resolve_path_in(env: &EnvSource, system_dir: &Path) -> PathBuf {
        Self::resolve_path_for_os(env, system_dir, false)
    }

    /// Platform-parameterized path resolution for deterministic cross-OS tests.
    pub fn resolve_path_for_os(env: &EnvSource, system_dir: &Path, is_windows: bool) -> PathBuf {
        if let Some(explicit) = env.get_non_empty(ONEUPTIME_AGENT_CONFIG_PATH_ENV) {
            return PathBuf::from(explicit);
        }
        if is_dir_usable(system_dir) {
            return system_dir.join("config.json");
        }
        if let Some(home) = user_home_dir(env, is_windows) {
            let user_dir = home.join(".oneuptime-infrastructure-agent");
            return user_dir.join("config.json");
        }
        system_dir.join("config.json")
    }

    /// Loads `HostConfigFile` from `path`.
    pub fn load_from_path(path: &Path) -> Result<Self, ConfigError> {
        let raw = fs::read_to_string(path)?;
        let parsed: Self = serde_json::from_str(&raw)?;
        Ok(parsed)
    }

    /// Saves `HostConfigFile` to `path` with pretty-printed JSON, creating parent
    /// directories if needed, so that only its owner can read it: it holds the secret
    /// key and the proxy's password.
    ///
    /// The file is written beside `path` and then put in its place. A file that is there
    /// already, readable by others, is replaced and not written into: whoever has it open
    /// never sees the new secret. A symlink keeps pointing at the file it points at.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        self.save_limited_by(path, limit_to_owner)
    }

    /// `save_to_path`, with what limits a new file to its owner injected (tests pass their own).
    fn save_limited_by(
        &self,
        path: &Path,
        limit: impl FnOnce(&Path) -> Result<(), String>,
    ) -> Result<(), ConfigError> {
        let target = follow_symlinks(path);
        if target.is_dir() {
            return Err(invalid_config_path("config path is a directory"));
        }
        let name = target
            .file_name()
            .ok_or_else(|| invalid_config_path("config path names no file"))?;
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = format!("{}\n", serde_json::to_string_pretty(self)?);

        let mut staged_name = OsString::from(".");
        staged_name.push(name);
        staged_name.push(format!(".{}.tmp", Uuid::new_v4().simple()));
        let staged = target.with_file_name(staged_name);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&staged)?;

        // Before the secret is in it. A host whose file system knows no permissions is
        // still monitored: it says so, and keeps the file it always had.
        if let Err(reason) = limit(&staged) {
            warn!(
                path = %target.display(),
                reason = %reason,
                "The agent's configuration could not be limited to administrators: other users of this computer may be able to read the secret key in it"
            );
        }
        #[cfg(unix)]
        keep_owner(&target, &file);
        let written = file
            .write_all(body.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(err) = written.and_then(|()| fs::rename(&staged, &target)) {
            let _ = fs::remove_file(&staged);
            return Err(ConfigError::Io(err));
        }
        Ok(())
    }

    /// The proxy the agent connects through: `proxy_url`, with `proxy_port`,
    /// `proxy_username` and `proxy_password` each in the place of that part of it.
    ///
    /// `None` without a `proxy_url`: the other three only say more about it. The URL holds
    /// the password, so it must never be logged (`proxy_url_for_log` can be).
    pub fn effective_proxy_url(&self) -> Result<Option<String>, ConfigError> {
        let raw = self.proxy_url.trim();
        if raw.is_empty() {
            return Ok(None);
        }
        let invalid = |key: &str, reason: String| ConfigError::InvalidValue {
            key: key.to_string(),
            reason,
        };
        let with_scheme = if raw.contains("://") {
            raw.to_string()
        } else {
            format!("http://{raw}")
        };
        let mut url =
            Url::parse(&with_scheme).map_err(|err| invalid("proxy_url", err.to_string()))?;
        if url.host_str().is_none() {
            return Err(invalid(
                "proxy_url",
                "proxy URL must include a host".to_string(),
            ));
        }
        let port_raw = self.proxy_port.trim();
        if !port_raw.is_empty() {
            let port = port_raw
                .parse::<u16>()
                .ok()
                .filter(|port| *port != 0)
                .ok_or_else(|| {
                    invalid(
                        "proxy_port",
                        format!("'{port_raw}' is not a port between 1 and 65535"),
                    )
                })?;
            url.set_port(Some(port)).map_err(|()| {
                invalid("proxy_port", format!("cannot set port {port} on proxy URL"))
            })?;
        }
        // `Url` escapes every character of a name or a password that has a meaning in a
        // URL but `%`, which it takes for an escape already made.
        let literal = |text: &str| text.replace('%', "%25");
        if !self.proxy_username.is_empty() {
            url.set_username(&literal(&self.proxy_username))
                .map_err(|()| {
                    invalid(
                        "proxy_username",
                        "cannot set username on proxy URL".to_string(),
                    )
                })?;
        }
        if !self.proxy_password.is_empty() {
            url.set_password(Some(&literal(&self.proxy_password)))
                .map_err(|()| {
                    invalid(
                        "proxy_password",
                        "cannot set password on proxy URL".to_string(),
                    )
                })?;
        }
        Ok(Some(url.to_string()))
    }

    /// `proxy_url` as a log may show it: without the username and password it may hold.
    pub fn proxy_url_for_log(&self) -> String {
        let Some((before, host)) = self.proxy_url.rsplit_once('@') else {
            return self.proxy_url.clone();
        };
        match before.split_once("://") {
            Some((scheme, _)) => format!("{scheme}://{host}"),
            None => host.to_string(),
        }
    }

    /// Removes the configuration file at `path`.
    pub fn remove_at_path(path: &Path) -> Result<(), ConfigError> {
        fs::remove_file(path)?;
        Ok(())
    }

    /// Validates that required fields (`secret_key` and `oneuptime_url`) are present.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if self.secret_key.trim().is_empty() {
            return Err(ConfigError::MissingRequired("secret_key".to_string()));
        }
        if self.oneuptime_url.trim().is_empty() {
            return Err(ConfigError::MissingRequired("oneuptime_url".to_string()));
        }
        Ok(())
    }
}

fn invalid_config_path(reason: &str) -> ConfigError {
    ConfigError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        reason,
    ))
}

/// Symlinks followed before a path is taken for a loop, as many as Linux follows.
const MAX_SYMLINKS: usize = 40;

/// The file `path` names, which a symlink there, or a chain of them, points at. It need not
/// exist: a link may point at a file still to be written.
fn follow_symlinks(path: &Path) -> PathBuf {
    let mut target = path.to_path_buf();
    for _ in 0..MAX_SYMLINKS {
        let Ok(link) = fs::read_link(&target) else {
            break;
        };
        // A relative link starts from its own directory; joining an absolute one replaces it.
        target = match target.parent() {
            Some(dir) => dir.join(link),
            None => link,
        };
    }
    target
}

/// Gives the file that replaces `existing` the same owner, so an agent that runs as a user of
/// its own can still read its configuration. As far as it can: only root may give files away.
///
/// Not in a directory everyone can write to, where somebody else may have put `existing`.
#[cfg(unix)]
fn keep_owner(existing: &Path, file: &fs::File) {
    let Ok(replaced) = fs::metadata(existing) else {
        return;
    };
    let dir = existing
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if fs::metadata(dir).is_ok_and(|dir| dir.mode() & 0o002 == 0) {
        let _ = fchown(file, Some(replaced.uid()), Some(replaced.gid()));
    }
}

/// Unix creates the file with mode 0600, which already leaves it to its owner.
#[cfg(not(windows))]
fn limit_to_owner(_file: &Path) -> Result<(), String> {
    Ok(())
}

/// Windows has no mode to create a file with, and every user of the computer can read a file
/// in `%ProgramData%`.
#[cfg(windows)]
fn limit_to_owner(file: &Path) -> Result<(), String> {
    let (program, args) = windows_limit_command(std::env::var_os("SystemRoot"), file);
    let output = Command::new(&program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("{} could not be run: {err}", program.display()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(format!(
        "{} failed ({}): {}{}",
        program.display(),
        output.status,
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    ))
}

/// The command that leaves `file` to the system account, which the service runs as, the
/// administrators and the file's own owner, and nobody else.
///
/// The accounts are given by SID: their names are translated (`Administratoren` on a German
/// Windows).
#[cfg(any(windows, test))]
fn windows_limit_command(system_root: Option<OsString>, file: &Path) -> (PathBuf, Vec<OsString>) {
    const SYSTEM: &str = "*S-1-5-18:F";
    const ADMINISTRATORS: &str = "*S-1-5-32-544:F";
    const OWNER_RIGHTS: &str = "*S-1-3-4:F";
    let root = system_root.unwrap_or_else(|| OsString::from(r"C:\Windows"));
    let program = Path::new(&root).join("System32").join("icacls.exe");
    let mut args = vec![file.as_os_str().to_os_string()];
    args.extend(
        [
            "/inheritance:r",
            "/grant:r",
            SYSTEM,
            "/grant:r",
            ADMINISTRATORS,
            "/grant:r",
            OWNER_RIGHTS,
        ]
        .map(OsString::from),
    );
    (program, args)
}

fn is_dir_usable(dir: &Path) -> bool {
    if !dir.exists() && fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(format!(".oneuptime-write-probe-{}", std::process::id()));
    match fs::write(&probe, b"") {
        Ok(()) => {
            let _ = fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// Returns the default system configuration directory for the target platform.
pub fn default_system_config_dir(env: &EnvSource, is_windows: bool) -> PathBuf {
    if is_windows {
        let base = env
            .get_non_empty("PROGRAMDATA")
            .or_else(|| env.get_non_empty("ProgramData"))
            .unwrap_or_else(|| r"C:\ProgramData".to_string());
        PathBuf::from(base).join("oneuptime-infrastructure-agent")
    } else {
        PathBuf::from(SYSTEM_CONFIG_DIR)
    }
}

/// Returns the default system log directory for the target platform.
pub fn default_system_log_dir(env: &EnvSource, is_windows: bool) -> PathBuf {
    if is_windows {
        default_system_config_dir(env, true)
    } else {
        PathBuf::from(SYSTEM_LOG_DIR)
    }
}

fn user_home_dir(env: &EnvSource, is_windows: bool) -> Option<PathBuf> {
    if is_windows {
        env.get_non_empty("USERPROFILE")
            .or_else(|| env.get_non_empty("HOME"))
            .or_else(|| env.get_non_empty("LOCALAPPDATA"))
            .map(PathBuf::from)
    } else {
        env.get_non_empty("HOME").map(PathBuf::from)
    }
}

/// Resolves the host agent log file path, honoring `ONEUPTIME_AGENT_LOG_PATH`.
pub fn resolve_log_path(env: &EnvSource) -> PathBuf {
    let is_windows = cfg!(windows);
    let system_dir = default_system_log_dir(env, is_windows);
    resolve_log_path_for_os(env, &system_dir, is_windows)
}

/// Platform-parameterized log path resolution for deterministic tests.
pub fn resolve_log_path_for_os(env: &EnvSource, system_dir: &Path, is_windows: bool) -> PathBuf {
    if let Some(explicit) = env.get_non_empty(ONEUPTIME_AGENT_LOG_PATH_ENV) {
        return PathBuf::from(explicit);
    }
    if is_dir_usable(system_dir) {
        return system_dir.join(DEFAULT_LOG_FILENAME);
    }
    if let Some(home) = user_home_dir(env, is_windows) {
        return home
            .join(".oneuptime-infrastructure-agent")
            .join(DEFAULT_LOG_FILENAME);
    }
    system_dir.join(DEFAULT_LOG_FILENAME)
}

/// Returns the agent build/runtime version (`APP_VERSION` env -> compile-time `APP_VERSION` -> crate version).
pub fn resolved_agent_version(env: &EnvSource) -> String {
    env.get_non_empty("APP_VERSION")
        .or_else(|| {
            option_env!("APP_VERSION")
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(ToString::to_string)
        })
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string())
}

/// Resolves the telemetry ingestion key (`ONEUPTIME_INGESTION_KEY`, falling back
/// to `ONEUPTIME_TELEMETRY_INGESTION_KEY` and legacy `ONEUPTIME_API_KEY`).
pub fn resolve_ingestion_key(env: &EnvSource) -> Option<String> {
    env.get_non_empty("ONEUPTIME_INGESTION_KEY")
        .or_else(|| env.get_non_empty("ONEUPTIME_TELEMETRY_INGESTION_KEY"))
        .or_else(|| env.get_non_empty("ONEUPTIME_API_KEY"))
}

/// Returns the default health server port for a collector selection.
pub fn default_health_port_for_collectors(collectors: &[CollectorKind], env: &EnvSource) -> u16 {
    if collectors.len() == 1 {
        match collectors[0] {
            CollectorKind::K8sCost => return 13134,
            CollectorKind::K8sAi => {
                if let Some(p) = env
                    .get_non_empty("PORT")
                    .and_then(|raw| raw.parse::<u16>().ok())
                {
                    return p;
                }
                return 3876;
            }
            CollectorKind::ResourceAi | CollectorKind::HostAi => {
                if let Some(p) = env
                    .get_non_empty("PORT")
                    .and_then(|raw| raw.parse::<u16>().ok())
                {
                    return p;
                }
                return 3877;
            }
            _ => {}
        }
    }
    13133
}

/// Where an AI agent serves `/status`.
const AI_AGENT_HEALTH_HOST_ENV: &str = "ONEUPTIME_AI_AGENT_HEALTH_HOST";

/// This machine, or this container, only.
const LOOPBACK_ADDRESS: &str = "127.0.0.1";

/// Returns the default health server bind host for `collectors`.
///
/// `resource-ai` and `host-ai` default to loopback `127.0.0.1` (matching Node
/// `ResourceAIAgent/Config.ts` and `agents/HostAIAgent/docker-compose.yml` so
/// host-networked deployments do not expose `/status` across all interfaces),
/// while the others default to every address, IPv4 and IPv6, so that the kubelet's
/// probes reach them on any cluster.
pub fn default_health_host_for_collectors(collectors: &[CollectorKind]) -> &'static str {
    if !collectors.is_empty()
        && collectors
            .iter()
            .all(|c| matches!(c, CollectorKind::ResourceAi | CollectorKind::HostAi))
    {
        return LOOPBACK_ADDRESS;
    }
    EVERY_ADDRESS
}

/// Where an AI agent is told to serve `/status`: an IPv4 or IPv6 address, in brackets or not.
/// Anything else neither keeps the agent from starting nor opens it wider than was asked for
/// (`parseHealthHost`).
fn ai_agent_health_host(env: &EnvSource) -> Option<String> {
    let host = env.get_non_empty(AI_AGENT_HEALTH_HOST_ENV)?;
    let inner = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'));
    if let Ok(address) = inner.unwrap_or(&host).parse::<IpAddr>() {
        return Some(address.to_string());
    }
    warn!("{AI_AGENT_HEALTH_HOST_ENV}=\"{host}\" is not an IP address, so the health server listens on {LOOPBACK_ADDRESS}. Set it to an address such as 0.0.0.0 to serve it on every interface.");
    Some(LOOPBACK_ADDRESS.to_string())
}

/// Returns whether the local health HTTP server should be started by default
/// for `collectors` (disabled for standalone `host` unless `HEALTH_PORT`,
/// `HEALTH_HOST`, or `ONEUPTIME_AI_AGENT_HEALTH_HOST` is set).
pub fn default_health_server_enabled(collectors: &[CollectorKind], env: &EnvSource) -> bool {
    if env.get_non_empty("HEALTH_PORT").is_some()
        || env.get_non_empty("HEALTH_HOST").is_some()
        || env.get_non_empty(AI_AGENT_HEALTH_HOST_ENV).is_some()
    {
        return true;
    }
    !(collectors.len() == 1 && collectors[0] == CollectorKind::Host)
}

/// Parses comma-separated `key=value` pairs (e.g., `ONEUPTIME_LABELS`).
pub fn parse_key_value_labels(raw: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for pair in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            let key = k.trim();
            let val = v.trim();
            if !key.is_empty() && !val.is_empty() {
                map.insert(key.to_string(), val.to_string());
            }
        }
    }
    map
}

/// Parses a comma-separated list of non-empty trimmed strings.
pub fn parse_csv_list(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Shared runtime configuration for `oneuptime-agent`.
#[derive(Debug, Clone)]
pub struct AgentRuntimeConfig {
    /// Root OneUptime endpoint URL (without trailing slash).
    pub oneuptime_url: String,
    /// Optional OTLP / telemetry ingestion key.
    pub ingestion_key: Option<String>,
    /// Optional service token header (`x-oneuptime-service-token`).
    pub service_token: Option<String>,
    /// Optional effective HTTP/HTTPS proxy URL (`HTTPS_PROXY` preferred over `HTTP_PROXY`).
    pub proxy_url: Option<String>,
    /// Optional explicit HTTP proxy URL (`HTTP_PROXY` / `http_proxy`).
    pub http_proxy: Option<String>,
    /// Optional explicit HTTPS proxy URL (`HTTPS_PROXY` / `https_proxy`).
    pub https_proxy: Option<String>,
    /// Optional comma-separated proxy bypass list (`NO_PROXY` / `no_proxy`).
    pub no_proxy: Option<String>,
    /// Enabled collectors.
    pub collectors: Vec<CollectorKind>,
    /// Whether the local health HTTP server is enabled by default.
    pub health_server_enabled: bool,
    /// Local health server bind host.
    pub health_host: String,
    /// Local health server bind port (`0` selects an ephemeral port).
    pub health_port: u16,
    /// Optional WAL disk directory for bounded OTLP retry buffering.
    pub wal_dir: Option<PathBuf>,
    /// Maximum WAL bytes on disk (default 64 MiB).
    pub wal_max_bytes: u64,
    /// Maximum OTLP export retry attempts (`EXPORT_MAX_RETRIES`, default 5).
    pub export_max_retries: u32,
    /// Agent version string stamped on outgoing requests.
    pub agent_version: String,
}

impl AgentRuntimeConfig {
    /// Constructs runtime configuration from CLI collectors and environment.
    pub fn from_env(collectors: Vec<CollectorKind>, env: &EnvSource) -> Result<Self, ConfigError> {
        let oneuptime_url = env
            .get_non_empty("ONEUPTIME_URL")
            .unwrap_or_else(|| "http://localhost".to_string())
            .trim_end_matches('/')
            .to_string();
        let ingestion_key = resolve_ingestion_key(env);
        let service_token = env.get_non_empty("ONEUPTIME_SERVICE_TOKEN");
        let https_proxy = env
            .get_non_empty("HTTPS_PROXY")
            .or_else(|| env.get_non_empty("https_proxy"));
        let http_proxy = env
            .get_non_empty("HTTP_PROXY")
            .or_else(|| env.get_non_empty("http_proxy"));
        let no_proxy = env
            .get_non_empty("NO_PROXY")
            .or_else(|| env.get_non_empty("no_proxy"));
        let proxy_url = https_proxy.clone().or_else(|| http_proxy.clone());
        let health_server_enabled = default_health_server_enabled(&collectors, env);
        let health_host = ai_agent_health_host(env)
            .or_else(|| env.get_non_empty("HEALTH_HOST"))
            .unwrap_or_else(|| default_health_host_for_collectors(&collectors).to_string());
        let health_port = match env.get_non_empty("HEALTH_PORT") {
            Some(raw) => raw.parse::<u16>().map_err(|e| ConfigError::InvalidValue {
                key: "HEALTH_PORT".to_string(),
                reason: e.to_string(),
            })?,
            None => default_health_port_for_collectors(&collectors, env),
        };
        let wal_dir = env
            .get_non_empty("ONEUPTIME_AGENT_WAL_DIR")
            .map(PathBuf::from);
        let wal_max_bytes = match env.get_non_empty("ONEUPTIME_AGENT_WAL_MAX_BYTES") {
            Some(raw) => raw.parse::<u64>().map_err(|e| ConfigError::InvalidValue {
                key: "ONEUPTIME_AGENT_WAL_MAX_BYTES".to_string(),
                reason: e.to_string(),
            })?,
            None => 64 * 1024 * 1024,
        };
        let export_max_retries = env
            .get_non_empty("EXPORT_MAX_RETRIES")
            .and_then(|raw| raw.parse::<u32>().ok())
            .unwrap_or(5);
        let agent_version = resolved_agent_version(env);

        Ok(Self {
            oneuptime_url,
            ingestion_key,
            service_token,
            proxy_url,
            http_proxy,
            https_proxy,
            no_proxy,
            collectors,
            health_server_enabled,
            health_host,
            health_port,
            wal_dir,
            wal_max_bytes,
            export_max_retries,
            agent_version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::LogCapture;
    #[cfg(unix)]
    use std::io::Read;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;
    use tempfile::tempdir;

    #[test]
    fn collector_kind_round_trips_all_ten_variants() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(SUPPORTED_COLLECTORS.len(), 10);
        assert_eq!(CollectorKind::all().len(), 10);
        for &kind in CollectorKind::all() {
            let parsed = CollectorKind::from_str(kind.as_str())?;
            assert_eq!(parsed, kind);
            assert!(SUPPORTED_COLLECTORS.contains(&kind.as_str()));
        }
        assert!(CollectorKind::from_str("unknown").is_err());

        let list = parse_collector_list("host, docker, host , k8s-ai ")?;
        assert_eq!(
            list,
            vec![
                CollectorKind::Host,
                CollectorKind::Docker,
                CollectorKind::K8sAi
            ]
        );
        Ok(())
    }

    #[test]
    fn host_config_file_saves_loads_validates_and_removes() -> Result<(), Box<dyn std::error::Error>>
    {
        let dir = tempdir()?;
        let path = dir.path().join("nested").join("config.json");
        let cfg = HostConfigFile {
            secret_key: "secret-123".to_string(),
            oneuptime_url: "https://oneuptime.example".to_string(),
            proxy_url: "http://proxy.local:8080".to_string(),
            proxy_port: "8080".to_string(),
            proxy_username: "u".to_string(),
            proxy_password: "p".to_string(),
        };
        cfg.validate()?;
        cfg.save_to_path(&path)?;
        let loaded = HostConfigFile::load_from_path(&path)?;
        assert_eq!(loaded, cfg);

        let mut env = EnvSource::new();
        env.set(ONEUPTIME_AGENT_CONFIG_PATH_ENV, path.to_string_lossy());
        assert_eq!(HostConfigFile::resolve_path(&env), path);

        HostConfigFile::remove_at_path(&path)?;
        assert!(!path.exists());

        let empty = HostConfigFile::default();
        assert!(empty.validate().is_err());
        let no_url = HostConfigFile {
            secret_key: "k".to_string(),
            ..HostConfigFile::default()
        };
        assert!(no_url.validate().is_err());
        Ok(())
    }

    #[test]
    fn runtime_config_parses_env_and_labels() -> Result<(), Box<dyn std::error::Error>> {
        let mut env = EnvSource::new();
        env.set("ONEUPTIME_URL", "https://ou.test///");
        env.set("ONEUPTIME_API_KEY", "legacy-key");
        env.set("HEALTH_PORT", "14000");
        env.set("ONEUPTIME_AGENT_WAL_MAX_BYTES", "1048576");
        let cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::Host], &env)?;
        assert_eq!(cfg.oneuptime_url, "https://ou.test");
        assert_eq!(cfg.ingestion_key.as_deref(), Some("legacy-key"));
        assert_eq!(cfg.health_port, 14000);
        assert_eq!(cfg.wal_max_bytes, 1_048_576);

        env.set("ONEUPTIME_INGESTION_KEY", "primary-key");
        assert_eq!(resolve_ingestion_key(&env).as_deref(), Some("primary-key"));

        env.set("HEALTH_PORT", "not-a-port");
        assert!(AgentRuntimeConfig::from_env(vec![], &env).is_err());

        env.set("HEALTH_PORT", "14000");
        env.set("ONEUPTIME_AGENT_WAL_MAX_BYTES", "not-a-number");
        assert!(AgentRuntimeConfig::from_env(vec![], &env).is_err());

        // HostConfigFile::save_to_path creates nested parent dirs, and resolve_path falls back cleanly
        let tmp = tempfile::tempdir()?;
        let nested = tmp.path().join("deep/sub/config.json");
        HostConfigFile {
            secret_key: "k".to_string(),
            oneuptime_url: "https://oneuptime.com".to_string(),
            ..HostConfigFile::default()
        }
        .save_to_path(&nested)?;
        assert!(nested.exists());
        assert!(is_dir_usable(tmp.path()));

        let labels = parse_key_value_labels("env=prod, team = core , badpair , =nokey , noval=");
        assert_eq!(labels.get("env").map(String::as_str), Some("prod"));
        assert_eq!(labels.get("team").map(String::as_str), Some("core"));
        assert_eq!(labels.len(), 2);

        assert_eq!(parse_csv_list("a, b , ,c"), vec!["a", "b", "c"]);
        Ok(())
    }

    #[test]
    fn resolve_path_prefers_a_writable_system_dir_over_home(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let system_dir = tempdir()?;
        let mut env = EnvSource::new();
        env.set("HOME", "/home/someone");
        assert_eq!(
            HostConfigFile::resolve_path_in(&env, system_dir.path()),
            system_dir.path().join("config.json")
        );
        // The write probe is cleaned up again.
        assert_eq!(fs::read_dir(system_dir.path())?.count(), 0);
        Ok(())
    }

    #[test]
    fn resolve_path_falls_back_to_home_then_system_dir_when_system_dir_is_unusable(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let blocker = tmp.path().join("not-a-dir");
        fs::write(&blocker, b"")?;
        // A directory below a regular file can never be created.
        let system_dir = blocker.join("agent");

        let mut home_env = EnvSource::new();
        home_env.set("HOME", tmp.path().join("home").to_string_lossy());
        assert_eq!(
            HostConfigFile::resolve_path_in(&home_env, &system_dir),
            tmp.path()
                .join("home")
                .join(".oneuptime-infrastructure-agent")
                .join("config.json")
        );

        assert_eq!(
            HostConfigFile::resolve_path_in(&EnvSource::new(), &system_dir),
            system_dir.join("config.json")
        );
        Ok(())
    }

    #[test]
    fn is_dir_usable_rejects_an_existing_regular_file() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let file = tmp.path().join("config.json");
        fs::write(&file, b"{}")?;
        assert!(!is_dir_usable(&file));
        assert_eq!(fs::read(&file)?, b"{}");
        Ok(())
    }

    #[test]
    fn save_to_path_reports_io_errors_for_paths_with_no_or_empty_parent() {
        let cfg = HostConfigFile::default();
        // ".." has an empty parent (nothing to create) and "/" has none; both
        // are directories, so writing the file itself must fail.
        assert!(matches!(
            cfg.save_to_path(Path::new("..")),
            Err(ConfigError::Io(_))
        ));
        assert!(matches!(
            cfg.save_to_path(Path::new("/")),
            Err(ConfigError::Io(_))
        ));
    }

    fn secret_config(key: &str) -> HostConfigFile {
        HostConfigFile {
            secret_key: key.to_string(),
            oneuptime_url: "https://oneuptime.example".to_string(),
            proxy_password: "secret-proxy-password".to_string(),
            ..HostConfigFile::default()
        }
    }

    fn file_names(dir: &Path) -> std::io::Result<Vec<String>> {
        let mut names = fs::read_dir(dir)?
            .map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned()))
            .collect::<std::io::Result<Vec<String>>>()?;
        names.sort();
        Ok(names)
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_a_new_config_file_or_one_that_was_readable_by_all(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let dir = tmp.path().join("nested");
        let path = dir.join("config.json");
        let mode = |path: &Path| fs::metadata(path).map(|m| m.permissions().mode() & 0o7777);

        secret_config("first").save_to_path(&path)?;
        assert_eq!(mode(&path)?, 0o600, "a new file");

        for wider in [0o644, 0o666, 0o640, 0o604, 0o755] {
            fs::set_permissions(&path, fs::Permissions::from_mode(wider))?;
            // Somebody who had the file open before does not see the new secret either.
            let mut opened_before = fs::File::open(&path)?;
            let cfg = secret_config(&format!("key-{wider:o}"));
            cfg.save_to_path(&path)?;
            assert_eq!(mode(&path)?, 0o600, "a file that was {wider:o}");
            assert_eq!(HostConfigFile::load_from_path(&path)?, cfg);
            let mut seen = String::new();
            opened_before.read_to_string(&mut seen)?;
            assert!(!seen.contains(&cfg.secret_key), "{seen}");
        }
        assert_eq!(file_names(&dir)?, ["config.json"], "nothing is left behind");
        Ok(())
    }

    /// A service with a `User=` of its own reads the file as that user: `sudo ... configure`
    /// must not take it away from it.
    #[cfg(unix)]
    #[test]
    fn a_config_file_written_again_keeps_its_owner() -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let path = tmp.path().join("config.json");
        secret_config("first").save_to_path(&path)?;
        let ours = fs::metadata(&path)?;
        // Root may give the file to anyone, others only to a group they are in.
        let other_gid = if ours.uid() == 0 {
            Some(54_321)
        } else {
            rustix::process::getgroups()?
                .iter()
                .map(|gid| gid.as_raw())
                .find(|gid| *gid != ours.gid())
        };
        let other_uid = if ours.uid() == 0 { 54_321 } else { ours.uid() };
        let gid = other_gid.unwrap_or(ours.gid());
        std::os::unix::fs::chown(&path, Some(other_uid), Some(gid))?;

        secret_config("second").save_to_path(&path)?;
        let after = fs::metadata(&path)?;
        assert_eq!((after.uid(), after.gid()), (other_uid, gid));
        assert_eq!(after.permissions().mode() & 0o7777, 0o600);

        // Where everyone can put a file, its owner may be anyone: the new one is ours.
        fs::set_permissions(tmp.path(), fs::Permissions::from_mode(0o1777))?;
        secret_config("third").save_to_path(&path)?;
        let after = fs::metadata(&path)?;
        assert_eq!((after.uid(), after.gid()), (ours.uid(), ours.gid()));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_config_path_that_is_a_symlink_keeps_pointing_at_the_file(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let real = tmp.path().join("real");
        let etc = tmp.path().join("etc");
        fs::create_dir_all(&real)?;
        fs::create_dir_all(&etc)?;
        let link = etc.join("config.json");
        // Two links, both relative, to a file that is not there yet.
        std::os::unix::fs::symlink("../real/hop.json", &link)?;
        std::os::unix::fs::symlink("agent.json", real.join("hop.json"))?;
        for key in ["first", "second"] {
            let cfg = secret_config(key);
            cfg.save_to_path(&link)?;
            assert!(fs::symlink_metadata(&link)?.is_symlink());
            assert!(fs::symlink_metadata(real.join("hop.json"))?.is_symlink());
            assert_eq!(
                HostConfigFile::load_from_path(&real.join("agent.json"))?,
                cfg
            );
            let mode = fs::metadata(&link)?.permissions().mode() & 0o7777;
            assert_eq!(mode, 0o600);
        }
        assert_eq!(file_names(&etc)?, ["config.json"]);
        assert_eq!(file_names(&real)?, ["agent.json", "hop.json"]);

        // A link to itself ends, with an error.
        let looped = etc.join("loop.json");
        std::os::unix::fs::symlink("loop.json", &looped)?;
        assert_eq!(follow_symlinks(&looped), looped);
        Ok(())
    }

    /// On Windows a file is limited to its owner by a command: before the secret is written,
    /// and without which the host is still monitored.
    #[test]
    fn a_config_file_is_limited_to_its_owner_before_the_secret_is_in_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let path = tmp.path().join("config.json");
        fs::write(&path, "{}")?;
        let mut limited = None;
        let cfg = secret_config("first");
        cfg.save_limited_by(&path, |staged| {
            limited = Some((staged.to_path_buf(), fs::read(staged).ok()));
            Ok(())
        })?;
        let (staged, held) = limited.ok_or("the file was never limited")?;
        assert_eq!(held, Some(Vec::new()), "nothing is in the file yet");
        assert_eq!(staged.parent(), Some(tmp.path()));
        assert_ne!(staged, path);
        assert_eq!(HostConfigFile::load_from_path(&path)?, cfg);

        let logs = LogCapture::start()?;
        let cfg = secret_config("second");
        cfg.save_limited_by(&path, |_| Err("no permissions on FAT32".to_string()))?;
        assert_eq!(HostConfigFile::load_from_path(&path)?, cfg);
        assert_eq!(file_names(tmp.path())?, ["config.json"]);
        let text = logs.text()?;
        assert!(text.contains("could not be limited to administrators"));
        assert!(text.contains("no permissions on FAT32"));
        assert!(!text.contains("second"), "{text}");
        Ok(())
    }

    #[test]
    fn windows_leaves_the_config_file_to_the_system_administrators_and_its_owner() {
        let file = Path::new(r"C:\ProgramData\oneuptime-infrastructure-agent\.config.json.1.tmp");
        let (program, args) = windows_limit_command(Some(OsString::from(r"D:\Win")), file);
        assert_eq!(
            program,
            Path::new(r"D:\Win").join("System32").join("icacls.exe")
        );
        // Inheritance off, so what every user may do in %ProgramData% no longer counts; then
        // the only three accounts, by SID: SYSTEM, Administrators, the file's owner.
        assert_eq!(
            args,
            [
                file.as_os_str(),
                "/inheritance:r".as_ref(),
                "/grant:r".as_ref(),
                "*S-1-5-18:F".as_ref(),
                "/grant:r".as_ref(),
                "*S-1-5-32-544:F".as_ref(),
                "/grant:r".as_ref(),
                "*S-1-3-4:F".as_ref(),
            ]
        );
        let (program, _) = windows_limit_command(None, file);
        assert!(program.starts_with(r"C:\Windows"));
    }

    #[test]
    fn the_effective_proxy_is_proxy_url_with_each_given_part_in_its_place(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // (proxy_url, proxy_port, proxy_username, proxy_password) -> the proxy used
        let cases = [
            (["", "", "", ""], None),
            // Nothing says which proxy: none is used, as before the flags were read.
            (["", "3128", "ops", "pw"], None),
            (
                ["http://proxy.local:3128", "", "", ""],
                Some("http://proxy.local:3128/"),
            ),
            (
                ["proxy.local", "8080", "", ""],
                Some("http://proxy.local:8080/"),
            ),
            (
                ["http://proxy.local:3128", "8080", "", ""],
                Some("http://proxy.local:8080/"),
            ),
            (
                ["https://proxy.local", "", "ops", ""],
                Some("https://ops@proxy.local/"),
            ),
            (
                ["http://proxy.local", "3128", "ops@corp", "p:ss/word#1"],
                Some("http://ops%40corp:p%3Ass%2Fword%231@proxy.local:3128/"),
            ),
            // A password is what it says, `%` and all: `100%25` is not `100%`.
            (
                ["http://proxy.local", "", "ops", "a%41b 100%"],
                Some("http://ops:a%2541b%20100%25@proxy.local/"),
            ),
            // A URL that has credentials keeps the part no flag gives.
            (
                ["http://alice:secret@proxy.local:9000", "", "", ""],
                Some("http://alice:secret@proxy.local:9000/"),
            ),
            (
                ["http://alice:secret@proxy.local", "3128", "bob", ""],
                Some("http://bob:secret@proxy.local:3128/"),
            ),
            (
                ["http://alice:old@proxy.local", "", "", "new"],
                Some("http://alice:new@proxy.local/"),
            ),
            (
                ["http://alice:p%40ss@proxy.local", "", "", ""],
                Some("http://alice:p%40ss@proxy.local/"),
            ),
            (
                [" http://[2001:db8::1] ", " 3128 ", "", ""],
                Some("http://[2001:db8::1]:3128/"),
            ),
        ];
        for ([url, port, username, password], expected) in cases {
            let cfg = HostConfigFile {
                proxy_url: url.to_string(),
                proxy_port: port.to_string(),
                proxy_username: username.to_string(),
                proxy_password: password.to_string(),
                ..HostConfigFile::default()
            };
            assert_eq!(cfg.effective_proxy_url()?.as_deref(), expected, "{cfg:?}");
        }

        for (url, port, wrong) in [
            ("http://proxy.local", "0", "proxy_port"),
            ("http://proxy.local", "abc", "proxy_port"),
            ("http://proxy.local", "70000", "proxy_port"),
            ("://bad proxy", "", "proxy_url"),
            ("http://", "", "proxy_url"),
        ] {
            let cfg = HostConfigFile {
                proxy_url: url.to_string(),
                proxy_port: port.to_string(),
                proxy_password: "secret-proxy-password".to_string(),
                ..HostConfigFile::default()
            };
            let err = cfg.effective_proxy_url().err().ok_or("must be refused")?;
            assert!(
                matches!(&err, ConfigError::InvalidValue { key, .. } if key == wrong),
                "{url} {port}: {err}"
            );
            assert!(!err.to_string().contains("secret-proxy-password"));
        }
        Ok(())
    }

    #[test]
    fn a_proxy_url_in_a_log_shows_no_credentials() {
        for (url, shown) in [
            ("", ""),
            ("http://proxy.local:3128", "http://proxy.local:3128"),
            (
                "http://ops:p@ss@proxy.local:3128",
                "http://proxy.local:3128",
            ),
            ("ops:pw@proxy.local", "proxy.local"),
        ] {
            let cfg = HostConfigFile {
                proxy_url: url.to_string(),
                ..HostConfigFile::default()
            };
            assert_eq!(cfg.proxy_url_for_log(), shown);
        }
    }

    #[test]
    fn windows_config_and_log_paths_and_collector_health_defaults_match_spec(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut win_env = EnvSource::new();
        win_env.set("PROGRAMDATA", "/tmp/nonexistent-programdata-ou");
        win_env.set("USERPROFILE", "/tmp/win-user");
        let win_sys = default_system_config_dir(&win_env, true);
        assert!(win_sys
            .to_string_lossy()
            .ends_with("oneuptime-infrastructure-agent"));

        // When system dir is unusable, Windows falls back to USERPROFILE.
        let tmp = tempdir()?;
        let blocker = tmp.path().join("blocker");
        fs::write(&blocker, b"")?;
        let unusable = blocker.join("dir");
        let resolved_cfg = HostConfigFile::resolve_path_for_os(&win_env, &unusable, true);
        assert_eq!(
            resolved_cfg,
            PathBuf::from("/tmp/win-user")
                .join(".oneuptime-infrastructure-agent")
                .join("config.json")
        );
        let resolved_log = resolve_log_path_for_os(&win_env, &unusable, true);
        assert_eq!(
            resolved_log,
            PathBuf::from("/tmp/win-user")
                .join(".oneuptime-infrastructure-agent")
                .join("oneuptime-infrastructure-agent.log")
        );

        // Explicit ONEUPTIME_AGENT_LOG_PATH overrides default.
        let mut log_env = EnvSource::new();
        log_env.set(ONEUPTIME_AGENT_LOG_PATH_ENV, "/custom/agent.log");
        assert_eq!(
            resolve_log_path(&log_env),
            PathBuf::from("/custom/agent.log")
        );

        // Standalone host disables health server by default unless HEALTH_PORT is set.
        let empty = EnvSource::new();
        let host_cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::Host], &empty)?;
        assert!(!host_cfg.health_server_enabled);

        let cost_cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::K8sCost], &empty)?;
        assert!(cost_cfg.health_server_enabled);
        assert_eq!(cost_cfg.health_port, 13134);

        let k8s_ai_cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::K8sAi], &empty)?;
        assert!(k8s_ai_cfg.health_server_enabled);
        assert_eq!(k8s_ai_cfg.health_port, 3876);

        let res_ai_cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::ResourceAi], &empty)?;
        assert!(res_ai_cfg.health_server_enabled);
        assert_eq!(res_ai_cfg.health_host, "127.0.0.1");
        assert_eq!(res_ai_cfg.health_port, 3877);

        let host_ai_cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::HostAi], &empty)?;
        assert!(host_ai_cfg.health_server_enabled);
        assert_eq!(host_ai_cfg.health_host, "127.0.0.1");
        assert_eq!(host_ai_cfg.health_port, 3877);

        // `PORT` and `ONEUPTIME_AI_AGENT_HEALTH_HOST` override defaults cleanly for host/resource AI.
        let mut ai_override_env = EnvSource::new();
        ai_override_env.set("PORT", "3899");
        ai_override_env.set("HEALTH_HOST", "10.0.0.5");
        ai_override_env.set("ONEUPTIME_AI_AGENT_HEALTH_HOST", "0.0.0.0");
        let ai_override =
            AgentRuntimeConfig::from_env(vec![CollectorKind::HostAi], &ai_override_env)?;
        assert_eq!(ai_override.health_port, 3899);
        assert_eq!(ai_override.health_host, "0.0.0.0");
        for (host, listens_on) in [
            ("::", "::"),
            ("[::1]", "::1"),
            (" 10.0.0.7 ", "10.0.0.7"),
            // No address: it goes on, open no wider than before.
            ("localhost", "127.0.0.1"),
            ("0.0.0.0:3877", "127.0.0.1"),
        ] {
            ai_override_env.set("ONEUPTIME_AI_AGENT_HEALTH_HOST", host);
            let config =
                AgentRuntimeConfig::from_env(vec![CollectorKind::ResourceAi], &ai_override_env)?;
            assert_eq!(config.health_host, listens_on, "{host}");
        }

        // The kubelet asks a pod over IPv4 or IPv6, whichever the cluster has.
        assert_eq!(k8s_ai_cfg.health_host, EVERY_ADDRESS);
        assert_eq!(cost_cfg.health_host, EVERY_ADDRESS);

        let mut proxy_env = EnvSource::new();
        proxy_env.set("http_proxy", "http://proxy.local:8080");
        proxy_env.set("https_proxy", "http://sproxy.local:8443");
        proxy_env.set("no_proxy", ".svc,.cluster.local,localhost");
        let p_cfg = AgentRuntimeConfig::from_env(vec![CollectorKind::K8sLogs], &proxy_env)?;
        assert_eq!(p_cfg.http_proxy.as_deref(), Some("http://proxy.local:8080"));
        assert_eq!(
            p_cfg.https_proxy.as_deref(),
            Some("http://sproxy.local:8443")
        );
        assert_eq!(
            p_cfg.no_proxy.as_deref(),
            Some(".svc,.cluster.local,localhost")
        );
        Ok(())
    }

    #[test]
    fn debug_output_redacts_agent_credentials() {
        let host_cfg = HostConfigFile {
            secret_key: "host-secret-key-111".to_string(),
            oneuptime_url: "https://oneuptime.example.com".to_string(),
            proxy_url: "http://proxy.internal".to_string(),
            proxy_port: "8080".to_string(),
            proxy_username: "proxy-user".to_string(),
            proxy_password: "proxy-secret-pw-222".to_string(),
        };
        let host_dbg = format!("{host_cfg:?}");
        assert!(host_dbg.contains("[REDACTED]"));
        assert!(!host_dbg.contains("host-secret-key-111"));
        assert!(!host_dbg.contains("proxy-secret-pw-222"));

        let pve_cfg = crate::proxmox::ProxmoxClientConfig {
            candidates: vec!["https://pve.internal:8006".to_string()],
            token_id: Some("monitoring@pve!oneuptime".to_string()),
            token_secret: Some("pve-secret-token-333".to_string()),
            verify_tls: true,
            timeout: std::time::Duration::from_secs(10),
        };
        let pve_dbg = format!("{pve_cfg:?}");
        assert!(pve_dbg.contains("[REDACTED]"));
        assert!(!pve_dbg.contains("pve-secret-token-333"));

        let report = crate::host::ServerMonitorReport {
            secret_key: "monitor-secret-key-444".to_string(),
            basic_infrastructure_metrics: crate::host::BasicInfrastructureMetrics::default(),
            request_received_at: "2026-01-01T00:00:00.000Z".to_string(),
            only_check_request_received_at: false,
            processes: None,
            watched_processes: None,
            hostname: "web-01".to_string(),
            agent_version: "18.8.0".to_string(),
        };
        let report_dbg = format!("{report:?}");
        assert!(report_dbg.contains("[REDACTED]"));
        assert!(!report_dbg.contains("monitor-secret-key-444"));
    }
}
