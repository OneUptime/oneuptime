//! Configuration loading, collector enumeration, and InfrastructureAgent
//! `config.json` persistence.

use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use thiserror::Error;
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
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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

    /// Saves `HostConfigFile` atomically to `path` with pretty-printed JSON and
    /// owner-only (`0600`) permissions on Unix, creating parent directories if needed.
    ///
    /// Writes into a newly created sibling file (`0600`) and atomically renames it
    /// into place so `secret_key` and `proxy_password` are never world-readable and
    /// partial writes never corrupt an existing configuration. Symlinks are followed
    /// so writes land on the link's target.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        if target.is_dir() {
            return Err(ConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "config path is a directory",
            )));
        }
        if let Some(parent) = target.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let name = target.file_name().ok_or_else(|| {
            ConfigError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "config path names no file",
            ))
        })?;
        let mut staged_name = OsString::from(".");
        staged_name.push(name);
        staged_name.push(format!(".{}.tmp", Uuid::new_v4().simple()));
        let staged = target.with_file_name(staged_name);

        let body = format!("{}\n", serde_json::to_string_pretty(self)?);
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);

        let mut file = options.open(&staged)?;
        let written = file.write_all(body.as_bytes()).and_then(|()| file.flush());
        drop(file);
        let replaced = written.and_then(|()| fs::rename(&staged, &target));
        if let Err(err) = replaced {
            let _ = fs::remove_file(&staged);
            return Err(ConfigError::Io(err));
        }
        Ok(())
    }

    /// Composes the effective outbound proxy URL from `proxy_url`, `proxy_port`,
    /// `proxy_username`, and `proxy_password`.
    ///
    /// Returns `Ok(None)` when `proxy_url` is blank. When `proxy_port` or credentials
    /// are configured, they are merged into the parsed `Url` (percent-encoding special
    /// characters in username/password). Never log the returned string.
    pub fn effective_proxy_url(&self) -> Result<Option<String>, ConfigError> {
        let raw = self.proxy_url.trim();
        if raw.is_empty() {
            return Ok(None);
        }
        let with_scheme = if raw.contains("://") {
            raw.to_string()
        } else {
            format!("http://{raw}")
        };
        let mut url = Url::parse(&with_scheme).map_err(|err| ConfigError::InvalidValue {
            key: "proxy_url".to_string(),
            reason: err.to_string(),
        })?;
        if url.host_str().is_none() {
            return Err(ConfigError::InvalidValue {
                key: "proxy_url".to_string(),
                reason: "proxy URL must include a host".to_string(),
            });
        }
        let port_raw = self.proxy_port.trim();
        if !port_raw.is_empty() {
            let port: u16 = port_raw.parse().map_err(|_| ConfigError::InvalidValue {
                key: "proxy_port".to_string(),
                reason: format!("invalid port '{port_raw}'"),
            })?;
            if port == 0 {
                return Err(ConfigError::InvalidValue {
                    key: "proxy_port".to_string(),
                    reason: "port must be between 1 and 65535".to_string(),
                });
            }
            url.set_port(Some(port))
                .map_err(|()| ConfigError::InvalidValue {
                    key: "proxy_port".to_string(),
                    reason: format!("cannot set port {port} on proxy URL"),
                })?;
        }
        if !self.proxy_username.is_empty() || !self.proxy_password.is_empty() {
            url.set_username(&self.proxy_username)
                .map_err(|()| ConfigError::InvalidValue {
                    key: "proxy_username".to_string(),
                    reason: "cannot set username on proxy URL".to_string(),
                })?;
            let password =
                (!self.proxy_password.is_empty()).then_some(self.proxy_password.as_str());
            url.set_password(password)
                .map_err(|()| ConfigError::InvalidValue {
                    key: "proxy_password".to_string(),
                    reason: "cannot set password on proxy URL".to_string(),
                })?;
        }
        Ok(Some(url.to_string()))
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

/// Returns the default health server bind host for `collectors`.
///
/// `resource-ai` and `host-ai` default to loopback `127.0.0.1` (matching Node
/// `ResourceAIAgent/Config.ts` and `agents/HostAIAgent/docker-compose.yml` so
/// host-networked deployments do not expose `/status` across all interfaces),
/// while Kubernetes collectors default to `0.0.0.0` so kubelet probes reach them.
pub fn default_health_host_for_collectors(collectors: &[CollectorKind]) -> &'static str {
    if !collectors.is_empty()
        && collectors
            .iter()
            .all(|c| matches!(c, CollectorKind::ResourceAi | CollectorKind::HostAi))
    {
        return "127.0.0.1";
    }
    "0.0.0.0"
}

/// Returns whether the local health HTTP server should be started by default
/// for `collectors` (disabled for standalone `host` unless `HEALTH_PORT`,
/// `HEALTH_HOST`, or `ONEUPTIME_AI_AGENT_HEALTH_HOST` is set).
pub fn default_health_server_enabled(collectors: &[CollectorKind], env: &EnvSource) -> bool {
    if env.get_non_empty("HEALTH_PORT").is_some()
        || env.get_non_empty("HEALTH_HOST").is_some()
        || env
            .get_non_empty("ONEUPTIME_AI_AGENT_HEALTH_HOST")
            .is_some()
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
        let health_host = env
            .get_non_empty("ONEUPTIME_AI_AGENT_HEALTH_HOST")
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

    #[cfg(unix)]
    #[test]
    fn save_to_path_writes_owner_only_0600_and_tightens_existing_permissions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let tmp = tempdir()?;
        let path = tmp.path().join("nested").join("config.json");
        let cfg = HostConfigFile {
            secret_key: "super-secret-key".to_string(),
            oneuptime_url: "https://oneuptime.example".to_string(),
            proxy_password: "secret-proxy-password".to_string(),
            ..HostConfigFile::default()
        };
        cfg.save_to_path(&path)?;

        let mode = fs::metadata(&path)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "newly written config.json must be 0600");

        // Pre-existing world-readable 0644 file must be atomically replaced with 0600.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644))?;
        assert_eq!(fs::metadata(&path)?.permissions().mode() & 0o777, 0o644);
        cfg.save_to_path(&path)?;
        let tightened = fs::metadata(&path)?.permissions().mode() & 0o777;
        assert_eq!(
            tightened, 0o600,
            "rewriting an existing 0644 config.json must tighten permissions to 0600"
        );

        // No staged temp files should remain beside config.json.
        let entries: Vec<String> = fs::read_dir(tmp.path().join("nested"))?
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["config.json".to_string()]);
        assert_eq!(HostConfigFile::load_from_path(&path)?, cfg);
        Ok(())
    }

    #[test]
    fn effective_proxy_url_composes_port_and_encoded_credentials(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(HostConfigFile::default().effective_proxy_url()?, None);

        let full = HostConfigFile {
            proxy_url: "http://proxy.example.com".to_string(),
            proxy_port: "3128".to_string(),
            proxy_username: "ops@corp".to_string(),
            proxy_password: "p:ss/word#1".to_string(),
            ..HostConfigFile::default()
        };
        assert_eq!(
            full.effective_proxy_url()?.as_deref(),
            Some("http://ops%40corp:p%3Ass%2Fword%231@proxy.example.com:3128/")
        );

        let bare_host = HostConfigFile {
            proxy_url: "proxy.example.com".to_string(),
            proxy_port: "8080".to_string(),
            ..HostConfigFile::default()
        };
        assert_eq!(
            bare_host.effective_proxy_url()?.as_deref(),
            Some("http://proxy.example.com:8080/")
        );

        let embedded = HostConfigFile {
            proxy_url: "http://alice:secret@proxy.local:9000".to_string(),
            ..HostConfigFile::default()
        };
        assert_eq!(
            embedded.effective_proxy_url()?.as_deref(),
            Some("http://alice:secret@proxy.local:9000/")
        );

        for bad_port in ["0", "abc", "70000"] {
            let bad = HostConfigFile {
                proxy_url: "http://proxy.local".to_string(),
                proxy_port: bad_port.to_string(),
                ..HostConfigFile::default()
            };
            assert!(
                matches!(
                    bad.effective_proxy_url(),
                    Err(ConfigError::InvalidValue { ref key, .. }) if key == "proxy_port"
                ),
                "expected invalid proxy_port for {bad_port}"
            );
        }

        let bad_url = HostConfigFile {
            proxy_url: "://bad proxy".to_string(),
            ..HostConfigFile::default()
        };
        assert!(matches!(
            bad_url.effective_proxy_url(),
            Err(ConfigError::InvalidValue { ref key, .. }) if key == "proxy_url"
        ));
        Ok(())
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

        // Kubernetes collectors continue binding 0.0.0.0 by default for kubelet probes.
        assert_eq!(k8s_ai_cfg.health_host, "0.0.0.0");
        assert_eq!(cost_cfg.health_host, "0.0.0.0");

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
}
