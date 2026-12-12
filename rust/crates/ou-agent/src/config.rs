//! Configuration loading, collector enumeration, and InfrastructureAgent
//! `config.json` persistence.

use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use thiserror::Error;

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

/// System-wide `config.json` directory, used when it is writable.
const SYSTEM_CONFIG_DIR: &str = "/etc/oneuptime-infrastructure-agent";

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
    /// When unset, checks `/etc/oneuptime-infrastructure-agent` if writable,
    /// otherwise falls back to `$HOME/.oneuptime-infrastructure-agent/config.json`.
    pub fn resolve_path(env: &EnvSource) -> PathBuf {
        Self::resolve_path_in(env, Path::new(SYSTEM_CONFIG_DIR))
    }

    /// `resolve_path` with the system directory injected (tests use temp dirs).
    fn resolve_path_in(env: &EnvSource, system_dir: &Path) -> PathBuf {
        if let Some(explicit) = env.get_non_empty(ONEUPTIME_AGENT_CONFIG_PATH_ENV) {
            return PathBuf::from(explicit);
        }
        if is_dir_usable(system_dir) {
            return system_dir.join("config.json");
        }
        if let Some(home) = env.get_non_empty("HOME") {
            let user_dir = PathBuf::from(home).join(".oneuptime-infrastructure-agent");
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

    /// Saves `HostConfigFile` to `path` with pretty-printed JSON, creating
    /// parent directories if needed.
    pub fn save_to_path(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let body = serde_json::to_string_pretty(self)?;
        fs::write(path, format!("{body}\n"))?;
        Ok(())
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

/// Resolves the telemetry ingestion key (`ONEUPTIME_INGESTION_KEY`, falling back
/// to legacy `ONEUPTIME_API_KEY`).
pub fn resolve_ingestion_key(env: &EnvSource) -> Option<String> {
    env.get_non_empty("ONEUPTIME_INGESTION_KEY")
        .or_else(|| env.get_non_empty("ONEUPTIME_API_KEY"))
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
    /// Optional HTTP proxy URL.
    pub proxy_url: Option<String>,
    /// Enabled collectors.
    pub collectors: Vec<CollectorKind>,
    /// Local health server bind host.
    pub health_host: String,
    /// Local health server bind port (`0` selects an ephemeral port).
    pub health_port: u16,
    /// Optional WAL disk directory for bounded OTLP retry buffering.
    pub wal_dir: Option<PathBuf>,
    /// Maximum WAL bytes on disk (default 64 MiB).
    pub wal_max_bytes: u64,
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
        let proxy_url = env
            .get_non_empty("HTTPS_PROXY")
            .or_else(|| env.get_non_empty("HTTP_PROXY"));
        let health_host = env
            .get_non_empty("HEALTH_HOST")
            .unwrap_or_else(|| "0.0.0.0".to_string());
        let health_port = match env.get_non_empty("HEALTH_PORT") {
            Some(raw) => raw.parse::<u16>().map_err(|e| ConfigError::InvalidValue {
                key: "HEALTH_PORT".to_string(),
                reason: e.to_string(),
            })?,
            None => 13133,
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
        let agent_version = env
            .get_non_empty("APP_VERSION")
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

        Ok(Self {
            oneuptime_url,
            ingestion_key,
            service_token,
            proxy_url,
            collectors,
            health_host,
            health_port,
            wal_dir,
            wal_max_bytes,
            agent_version,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
