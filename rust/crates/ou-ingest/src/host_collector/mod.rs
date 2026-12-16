//! Hosts OneUptime installs and configures (Node's `HostCollector*` modules at
//! `9d77202ce4e`).
//!
//! One command on the host (`install.sh` on Linux and macOS, `install.ps1` on Windows)
//! installs the OpenTelemetry Collector and `opampsupervisor`, which runs the collector and
//! keeps it on the config OneUptime sends it over OpAMP. The supervisor posts an
//! `AgentToServer` to `<OneUptime URL>/telemetry/opamp/v1` with the project's ingestion key,
//! and OneUptime answers with the config the host should run: the config picked for it on
//! its page, else the first Collector Config of the project that applies to it, else
//! OneUptime's default for its system.
//!
//! - [`policy`] and [`catalog`]: what a Collector Config may do, checked on every save, on
//!   the config read as Node read it (js-yaml 4's core schema).
//! - [`defaults`]: OneUptime's default config for each system.
//! - [`resolution`]: which config a host runs.
//! - [`opamp`]: the OpAMP messages and one exchange, without a database.
//! - [`store`]: the host's side in PostgreSQL around an exchange.
//! - [`hooks`]: the Collector Config's model hooks (Node's `HostCollectorConfigService`).

pub mod catalog;
mod core_yaml;
pub mod defaults;
pub mod hooks;
pub mod opamp;
pub mod policy;
pub mod resolution;
pub mod store;

pub use hooks::{register_model_hooks, HostCollectorConfigHooks};

use sha2::{Digest, Sha256};

/// The environment variable the installer gives the collector OneUptime's URL in.
pub const HOST_COLLECTOR_URL_ENV: &str = "ONEUPTIME_URL";
/// The environment variable the installer gives the collector the ingestion key in.
pub const HOST_COLLECTOR_INGESTION_KEY_ENV: &str = "ONEUPTIME_INGESTION_KEY";
/// How a config refers to OneUptime's URL.
pub const HOST_COLLECTOR_URL_REFERENCE: &str = "${env:ONEUPTIME_URL}";
/// How a config refers to the ingestion key. A config never holds the key itself.
pub const HOST_COLLECTOR_INGESTION_KEY_REFERENCE: &str = "${env:ONEUPTIME_INGESTION_KEY}";
/// Where every config's exporter sends to: OneUptime's OTLP path beside the OpAMP path.
pub const HOST_COLLECTOR_EXPORTER_ENDPOINT: &str = "${env:ONEUPTIME_URL}/otlp";
/// The installer's `--label key=value` flags reach OneUptime as agent description
/// attributes named `oneuptime.label.<key>`.
pub const HOST_COLLECTOR_LABEL_ATTRIBUTE_PREFIX: &str = "oneuptime.label.";
/// The longest config OneUptime keeps and sends.
pub const HOST_COLLECTOR_CONFIG_MAX_BYTES: usize = 128 * 1024;
/// The longest error a host's report may store.
pub const HOST_COLLECTOR_ERROR_MAX_LENGTH: usize = 4000;
/// The change note of a config's first version.
pub const HOST_COLLECTOR_CONFIG_CREATED_NOTE: &str = "Created";
/// The change note of a version with new YAML.
pub const HOST_COLLECTOR_CONFIG_CHANGED_NOTE: &str = "Changed";

/// The change note of a version that saves an older version's YAML again.
pub fn host_collector_config_restored_note(version_number: i64) -> String {
    format!("Put version {version_number} back")
}

/// The systems a Collector Config can be for, as OpenTelemetry's `os.type` names them
/// (`darwin` is macOS). `Any`: every host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostCollectorOsType {
    /// Every host, whatever its system.
    Any,
    /// Linux.
    Linux,
    /// Windows.
    Windows,
    /// macOS.
    MacOS,
}

impl HostCollectorOsType {
    /// The value stored in `HostCollectorConfig.osType` and `Host.osType`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Linux => "linux",
            Self::Windows => "windows",
            Self::MacOS => "darwin",
        }
    }

    /// A config's system, exactly as stored (`isHostCollectorOsType`), or `None`.
    pub fn from_config_value(value: &str) -> Option<Self> {
        match value {
            "any" => Some(Self::Any),
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            "darwin" => Some(Self::MacOS),
            _ => None,
        }
    }

    /// The system a host's `os.type` names (`getHostCollectorOsType`), or `None` for
    /// systems the installers do not support.
    pub fn from_reported(value: &str) -> Option<Self> {
        match ou_config::js::trim(value).to_lowercase().as_str() {
            "linux" => Some(Self::Linux),
            "windows" => Some(Self::Windows),
            "darwin" | "macos" => Some(Self::MacOS),
            _ => None,
        }
    }
}

/// Where a host stands with the config OneUptime sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostCollectorConfigStatus {
    /// The supervisor has connected and said nothing about a config yet.
    Waiting,
    /// It has the config and is starting the collector with it.
    Applying,
    /// The collector runs the config.
    Applied,
    /// The config did not start; the host went back to the last config that worked.
    Failed,
}

impl HostCollectorConfigStatus {
    /// The value stored in `Host.collectorConfigStatus`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Applying => "applying",
            Self::Applied => "applied",
            Self::Failed => "failed",
        }
    }

    /// A stored status, or `None` for anything else.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "waiting" => Some(Self::Waiting),
            "applying" => Some(Self::Applying),
            "applied" => Some(Self::Applied),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// The hash of a config (`getHostCollectorConfigHash`): SHA-256 of its YAML's bytes, as
/// 64 lowercase hex characters.
pub fn host_collector_config_hash(config_yaml: &str) -> String {
    hex::encode(Sha256::digest(config_yaml.as_bytes()))
}

/// A hash a host reported, as OneUptime stores it, or `None` when it is not one OneUptime
/// could have sent (empty, or not 32 bytes).
pub fn host_collector_config_hash_from_bytes(bytes: &[u8]) -> Option<String> {
    (bytes.len() == 32).then(|| hex::encode(bytes))
}

/// The text a host reported, cut to what OneUptime keeps (`truncateHostCollectorText`):
/// `None` for none, and the first 4000 UTF-16 units and an ellipsis past them.
pub fn truncate_host_collector_text(text: Option<&str>) -> Option<String> {
    let text = text.filter(|t| !t.is_empty())?;
    if text.encode_utf16().count() <= HOST_COLLECTOR_ERROR_MAX_LENGTH {
        return Some(text.to_string());
    }
    let units: Vec<u16> = text
        .encode_utf16()
        .take(HOST_COLLECTOR_ERROR_MAX_LENGTH)
        .collect();
    let mut cut = String::from_utf16_lossy(&units);
    cut.push('…');
    Some(cut)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hash_is_sha256_hex_of_the_exact_bytes() {
        assert_eq!(
            host_collector_config_hash(""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(host_collector_config_hash("a\n").len(), 64);
        assert_ne!(
            host_collector_config_hash("a\n"),
            host_collector_config_hash("a")
        );
    }

    #[test]
    fn a_reported_hash_is_kept_only_when_it_is_32_bytes() {
        assert_eq!(host_collector_config_hash_from_bytes(&[]), None);
        assert_eq!(host_collector_config_hash_from_bytes(&[1; 31]), None);
        assert_eq!(
            host_collector_config_hash_from_bytes(&[0xab; 32]).as_deref(),
            Some("abababababababababababababababababababababababababababababababab")
        );
    }

    #[test]
    fn reported_systems_are_read_as_node_reads_them() {
        assert_eq!(
            HostCollectorOsType::from_reported(" Linux "),
            Some(HostCollectorOsType::Linux)
        );
        assert_eq!(
            HostCollectorOsType::from_reported("macos"),
            Some(HostCollectorOsType::MacOS)
        );
        assert_eq!(HostCollectorOsType::from_reported("freebsd"), None);
        // A config's system is exact: "Linux" is not one.
        assert_eq!(HostCollectorOsType::from_config_value("Linux"), None);
        assert_eq!(
            HostCollectorOsType::from_config_value("any"),
            Some(HostCollectorOsType::Any)
        );
    }

    #[test]
    fn a_long_error_is_cut_with_an_ellipsis() {
        assert_eq!(truncate_host_collector_text(None), None);
        assert_eq!(truncate_host_collector_text(Some("")), None);
        assert_eq!(
            truncate_host_collector_text(Some("boom")).as_deref(),
            Some("boom")
        );
        let long = "x".repeat(HOST_COLLECTOR_ERROR_MAX_LENGTH + 10);
        let cut = truncate_host_collector_text(Some(&long)).unwrap_or_default();
        assert_eq!(cut.chars().count(), HOST_COLLECTOR_ERROR_MAX_LENGTH + 1);
        assert!(cut.ends_with('…'));
        assert_eq!(host_collector_config_restored_note(3), "Put version 3 back");
    }
}
