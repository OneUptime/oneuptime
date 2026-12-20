//! Shared preflight and configuration checks ported from `Scripts/Install/`
//! (`Preflight.js`, `DataDisk.js`, `OutboundProxyPreflight.js`, `ScaleTiers.js`,
//! `TrustedCaCertificates.js`, `OwnCertificate.js`, `ConfigSettings.js`,
//! `SettingValues.js`), used by both `oneuptime init` and `oneuptime doctor`.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::net::{IpAddr, SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_config::setting_not_read;
use ou_config::settings_list::{
    listed_values, read_setting_value, setting_definition, settings_list, SettingOwner,
    SettingType, SettingValueState,
};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::sign::{CertifiedKey, SigningKey};
use serde_json::Value;
use url::Url;
use x509_parser::extensions::GeneralName;
use x509_parser::prelude::{FromDer, X509Certificate};

use crate::compose::{compose, words};
use crate::console::listed;
use crate::doctor::config_checks::{
    host_findings, is_ip_address, is_valid_lets_encrypt_account_key, is_valid_lets_encrypt_email,
    split_host, DOCS_URL,
};
use crate::doctor::finding::{Finding, Level};
use crate::init::gigabytes;
use crate::runner::{Command, Finished, Runner};
use crate::settings::{is_placeholder_value, Environment, Settings};
use crate::CONFIG_FILE;

/// Guide anchor for moving OneUptime's data to a dedicated disk.
pub const DATA_DISK_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#put-oneuptimes-data-on-its-own-disk";
/// Guide anchor for outbound proxy configuration.
pub const OUTBOUND_PROXY_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#behind-an-outbound-proxy";
/// Guide anchor for custom CA trust.
pub const TRUSTED_CA_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#trust-your-own-certificate-authority";
/// Guide anchor for custom HOST certificate.
pub const OWN_CERT_DOCS_URL: &str =
    "https://oneuptime.com/docs/installation/docker-compose#use-your-own-certificate";
/// Settings reference URL.
pub const SETTINGS_REFERENCE_URL: &str =
    "https://oneuptime.com/docs/self-hosted/settings-reference";

/// Disks smaller than 100 GB trigger the larger-mounted-disk suggestion (`DataDisk.js`).
pub const SMALL_DISK_BYTES: u64 = 100 * 1_000_000_000;
/// Free space share threshold (20%, `DataDisk.js`).
pub const LOW_FREE_SHARE: f64 = 0.2;
/// Settings covered directly by `host_findings` (not repeated by `setting_value_findings`).
pub const HOST_SETTING_NAMES: [&str; 3] = ["HOST", "HTTP_PROTOCOL", "PROVISION_SSL"];

const MILLIS_PER_DAY: i64 = 24 * 60 * 60 * 1000;
const TRUSTED_CA_EXPIRY_WARN_DAYS: i64 = 30;
const OWN_CERT_EXPIRY_WARN_DAYS: i64 = 14;
const OWN_CERT_MAX_BYTES: u64 = 1024 * 1024;
const DOCKER_UNIT: &str = "docker.service";
const SYSTEMD_RUNTIME_DIR: &str = "/run/systemd/system";
const OFF_AT_BOOT: [&str; 4] = ["disabled", "enabled-runtime", "linked", "linked-runtime"];
const MASKED_AT_BOOT: [&str; 2] = ["masked", "masked-runtime"];
const EVERY_ADDRESS: [&str; 4] = ["", "0.0.0.0", "::", "[::]"];
const LOOPBACK_HOSTS: [&str; 4] = ["localhost", "127.0.0.1", "::1", "[::1]"];

// ============================================================================
// DataDisk.js
// ============================================================================

/// One filesystem line from `df -Pk` (`DataDisk.js`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiskInfo {
    /// Device name (`/dev/nvme0n1p1`, etc.).
    pub device: String,
    /// Total disk capacity in bytes.
    pub total_bytes: u64,
    /// Available space in bytes.
    pub free_bytes: u64,
    /// Mount point path.
    pub mount_point: String,
}

/// Parses `df -Pk` output into [`DiskInfo`] entries (`DataDisk.js::disksOf`).
pub fn disks_of(output: &str) -> Vec<DiskInfo> {
    output
        .split('\n')
        .skip(1)
        .filter_map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 6 {
                return None;
            }
            let total_kib = fields[1].parse::<u64>().ok()?;
            let free_kib = fields[3].parse::<u64>().ok()?;
            Some(DiskInfo {
                device: fields[0].to_string(),
                total_bytes: total_kib.saturating_mul(1024),
                free_bytes: free_kib.saturating_mul(1024),
                mount_point: fields[5..].join(" "),
            })
        })
        .collect()
}

/// Returns the disk holding `directory` via `df -Pk` (`DataDisk.js::diskAt`).
pub fn disk_at(runner: &dyn Runner, directory: &str) -> Option<DiskInfo> {
    if directory.trim().is_empty() {
        return None;
    }
    let result = runner.run(&Command::new("df", ["-Pk", directory]));
    if !result.succeeded() {
        return None;
    }
    disks_of(&result.stdout).into_iter().last()
}

/// Lists local non-loop `/dev/*` disks via `df -Pkl` (`DataDisk.js::mountedDisks`).
pub fn mounted_disks(runner: &dyn Runner) -> Vec<DiskInfo> {
    let result = runner.run(&Command::new("df", ["-Pkl"]));
    if !result.succeeded() {
        return Vec::new();
    }
    disks_of(&result.stdout)
        .into_iter()
        .filter(|disk| disk.device.starts_with("/dev/") && !disk.device.starts_with("/dev/loop"))
        .collect()
}

/// Finds a larger mounted disk with more free space than `disk` (`DataDisk.js::largerDiskOf`).
pub fn larger_disk_of(disk: &DiskInfo, disks: &[DiskInfo]) -> Option<DiskInfo> {
    if disk.total_bytes >= SMALL_DISK_BYTES {
        return None;
    }
    let mut best: Option<&DiskInfo> = None;
    for other in disks {
        if other.device != disk.device
            && other.total_bytes > disk.total_bytes
            && other.free_bytes > disk.free_bytes
            && best.is_none_or(|b| other.free_bytes > b.free_bytes)
        {
            best = Some(other);
        }
    }
    best.cloned()
}

/// Warns when Docker's data root sits on a disk under 100 GB while a larger one is mounted.
pub fn data_disk_findings(
    runner: &dyn Runner,
    disk: Option<&DiskInfo>,
    root_directory: &str,
) -> Vec<Finding> {
    let Some(disk) = disk.filter(|d| d.total_bytes < SMALL_DISK_BYTES) else {
        return Vec::new();
    };
    let Some(larger) = larger_disk_of(disk, &mounted_disks(runner)) else {
        return Vec::new();
    };
    vec![Finding::new(
        "docker-data-disk-small",
        Level::Warn,
        format!(
            "Docker keeps its data at {root_directory}, on a disk of {}, while {} has {} free. OneUptime's databases grow with your data: give them the larger disk, as the guide says: {DATA_DISK_URL}",
            gigabytes(disk.total_bytes),
            larger.mount_point,
            gigabytes(larger.free_bytes),
        ),
        None,
    )]
}

// ============================================================================
// Preflight.js::dockerBootFindings
// ============================================================================

/// Host identity used to determine whether `docker.service` runs locally under systemd.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostInfo {
    /// OS platform (`"linux"`, `"macos"`, etc.).
    pub platform: String,
    /// This machine's hostname.
    pub hostname: String,
    /// Whether `/run/systemd/system` exists.
    pub systemd: bool,
}

impl HostInfo {
    /// Detects this machine's platform, hostname, and systemd state.
    pub fn current() -> Self {
        let hostname = fs::read_to_string("/etc/hostname")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                fs::read_to_string("/proc/sys/kernel/hostname")
                    .ok()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        Self {
            platform: std::env::consts::OS.to_string(),
            hostname,
            systemd: Path::new(SYSTEMD_RUNTIME_DIR).exists(),
        }
    }
}

/// Daemon name and rootless flag from `docker info`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DaemonInfo {
    /// Docker's `.Name`.
    pub name: String,
    /// Whether `.SecurityOptions` contains `name=rootless`.
    pub rootless: bool,
}

fn first_line_of(result: &Finished) -> String {
    let text = format!("{}\n{}", result.stderr, result.stdout);
    text.split('\n')
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(str::to_string)
        .or_else(|| result.error.clone())
        .unwrap_or_else(|| "no answer".to_string())
}

/// Checks whether `docker.service` is enabled at boot under systemd (`Preflight.js::dockerBootFindings`).
pub fn docker_boot_findings(
    runner: &dyn Runner,
    daemon: &DaemonInfo,
    host: &HostInfo,
    untold_notes: bool,
) -> Vec<Finding> {
    if host.platform != "linux" || daemon.name.is_empty() || daemon.name != host.hostname {
        return Vec::new();
    }
    let untold = |reason: String| -> Vec<Finding> {
        if untold_notes {
            vec![Finding::note(
                "docker-boot-unknown",
                format!(
                    "Could not tell whether Docker starts at boot: {reason}. OneUptime comes back after a reboot only if Docker does, so make sure it starts at every boot."
                ),
            )]
        } else {
            Vec::new()
        }
    };
    if !host.systemd {
        return untold("this server does not run systemd".to_string());
    }
    if daemon.rootless {
        return untold("it runs rootless, as a user's service".to_string());
    }
    let result = runner.run(&Command::new(
        "systemctl",
        [
            "show",
            DOCKER_UNIT,
            "--property=ActiveState",
            "--property=UnitFileState",
        ],
    ));
    if !result.succeeded() {
        return untold(format!("systemctl said {}", first_line_of(&result)));
    }
    let mut state: HashMap<&str, &str> = HashMap::new();
    for line in result.stdout.split('\n') {
        if let Some((key, value)) = line.split_once('=') {
            state.insert(key.trim(), value.trim());
        }
    }
    if state.get("ActiveState").copied() != Some("active") {
        return untold(format!("systemd does not run it as {DOCKER_UNIT}"));
    }
    let unit_state = state.get("UnitFileState").copied().unwrap_or_default();
    if unit_state == "enabled" {
        return Vec::new();
    }
    let off = format!(
        "Docker does not start at boot ({DOCKER_UNIT} is {unit_state}), so OneUptime will not come back after a reboot"
    );
    if OFF_AT_BOOT.contains(&unit_state) {
        return vec![Finding::warn(
            "docker-boot-disabled",
            format!("{off}: run sudo systemctl enable docker."),
            "Run sudo systemctl enable docker.",
        )];
    }
    if MASKED_AT_BOOT.contains(&unit_state) {
        return vec![Finding::warn(
            "docker-boot-masked",
            format!("{off}: run sudo systemctl unmask docker, then sudo systemctl enable docker."),
            "Run sudo systemctl unmask docker, then sudo systemctl enable docker.",
        )];
    }
    let shown = if unit_state.is_empty() {
        "in no state systemd names"
    } else {
        unit_state
    };
    untold(format!("{DOCKER_UNIT} is {shown}"))
}

// ============================================================================
// OutboundProxyPreflight.js
// ============================================================================

const CONTAINER_PROXY_SETTINGS: [&str; 2] = ["HTTPS_PROXY", "HTTP_PROXY"];
const SHELL_PROXY_VARIABLES: [&str; 6] = [
    "HTTPS_PROXY",
    "https_proxy",
    "HTTP_PROXY",
    "http_proxy",
    "ALL_PROXY",
    "all_proxy",
];

/// Parsed proxy host & safe display string (`host:port`, never credentials).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyHost {
    /// Bare hostname without brackets.
    pub host: String,
    /// `hostname:port` display without credentials.
    pub shown: String,
}

/// Parses a proxy URL safely without exposing credentials (`OutboundProxyPreflight.js::proxyHostOf`).
pub fn proxy_host_of(value: &str) -> Option<ProxyHost> {
    let with_scheme = if value.contains("://") {
        value.to_string()
    } else {
        format!("http://{value}")
    };
    let parsed = Url::parse(&with_scheme).ok()?;
    let host_raw = parsed.host_str()?;
    let host = host_raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host_raw)
        .to_string();
    if host.is_empty() {
        return None;
    }
    let port = parsed.port().or_else(|| match parsed.scheme() {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    });
    let shown = match port {
        Some(p) => format!("{host_raw}:{p}"),
        None => host_raw.to_string(),
    };
    Some(ProxyHost { host, shown })
}

fn described_proxy(value: &str) -> String {
    proxy_host_of(value).map_or_else(|| "a value that is not a URL".to_string(), |p| p.shown)
}

fn is_proxy_loopback_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") || lower == "::1" || lower == "0.0.0.0"
    {
        return true;
    }
    let parts: Vec<&str> = lower.split('.').collect();
    parts.len() == 4
        && parts[0] == "127"
        && parts[1..]
            .iter()
            .all(|part| (1..=3).contains(&part.len()) && part.bytes().all(|b| b.is_ascii_digit()))
}

fn proxy_in_map<'a>(
    get: impl Fn(&str) -> Option<&'a str>,
    names: &[&'static str],
) -> Option<(&'static str, String)> {
    for &name in names {
        if let Some(value) = get(name).map(str::trim).filter(|v| !v.is_empty()) {
            return Some((name, value.to_string()));
        }
    }
    None
}

/// Checks the Docker daemon's proxy when the shell or `config.env` sets one (`daemonProxyFindings`).
pub fn daemon_proxy_findings(
    process: &HashMap<String, String>,
    settings: &Settings,
    runner: Option<&dyn Runner>,
    command: &str,
) -> Vec<Finding> {
    let env = Environment::new(settings.clone(), process.clone());
    let container_proxy = proxy_in_map(|k| env.get(k), &CONTAINER_PROXY_SETTINGS);
    let shell_proxy = proxy_in_map(
        |k| process.get(k).map(String::as_str),
        &SHELL_PROXY_VARIABLES,
    );
    let Some((_, any_value)) = container_proxy.or(shell_proxy) else {
        return Vec::new();
    };
    let Some(runner) = runner else {
        return Vec::new();
    };
    let info = runner.run(&Command::new(
        "docker",
        ["info", "--format", "{{.HTTPProxy}}|{{.HTTPSProxy}}"],
    ));
    if !info.succeeded() {
        return vec![Finding::new(
            "outbound-proxy-daemon-unreadable",
            Level::Warn,
            format!(
                "Could not read the Docker daemon's proxy (docker info). If pulling OneUptime's images times out, give the daemon your proxy as {OUTBOUND_PROXY_DOCS_URL} shows, restart Docker, then run {command} again."
            ),
            None,
        )];
    }
    let fields: Vec<&str> = info.stdout.trim().split('|').collect();
    let http_proxy = fields.first().copied().unwrap_or_default().trim();
    let https_proxy = fields.get(1).copied().unwrap_or_default().trim();
    if http_proxy.is_empty() && https_proxy.is_empty() {
        return vec![Finding::new(
            "outbound-proxy-daemon-missing",
            Level::Warn,
            format!(
                "This server sends through a proxy ({}), but the Docker daemon has none (docker info), and it is the daemon that pulls OneUptime's images: the pulls will time out. Give the daemon your proxy (sudo systemctl edit docker, as {OUTBOUND_PROXY_DOCS_URL} shows), restart Docker, then run {command} again. If Docker reaches its registry another way, such as a registry mirror, ignore this.",
                described_proxy(&any_value),
            ),
            None,
        )];
    }
    Vec::new()
}

/// Checks shell, `config.env`, loopback, and daemon outbound proxy settings (`outboundProxyFindings`).
pub fn outbound_proxy_findings(
    process: &HashMap<String, String>,
    settings: &Settings,
    runner: Option<&dyn Runner>,
) -> Vec<Finding> {
    let env = Environment::new(settings.clone(), process.clone());
    let shell_proxy = proxy_in_map(
        |k| process.get(k).map(String::as_str),
        &SHELL_PROXY_VARIABLES,
    );
    let container_proxy = proxy_in_map(|k| env.get(k), &CONTAINER_PROXY_SETTINGS);
    let from_config = container_proxy
        .as_ref()
        .is_some_and(|(name, _)| settings.has(name));
    let mut findings = Vec::new();

    if let (Some((shell_name, shell_value)), None) = (&shell_proxy, &container_proxy) {
        findings.push(Finding::new(
            "outbound-proxy-not-in-config",
            Level::Warn,
            format!(
                "Your shell sends through a proxy ({shell_name}, {}), but config.env names none, so OneUptime's app and global Runner send directly. If this server reaches the internet only through it, set HTTPS_PROXY and HTTP_PROXY in config.env, then run npm start again. See {OUTBOUND_PROXY_DOCS_URL}",
                described_proxy(shell_value),
            ),
            None,
        ));
    } else if let Some((name, value)) = container_proxy.as_ref().filter(|_| !from_config) {
        findings.push(Finding::new(
            "outbound-proxy-from-shell",
            Level::Warn,
            format!(
                "OneUptime's app and global Runner take the proxy in your shell ({name}, {}), as config.env names none. Set HTTPS_PROXY, HTTP_PROXY and NO_PROXY in config.env, so they keep it whatever shell runs npm start: npm run update adds them. See {OUTBOUND_PROXY_DOCS_URL}",
                described_proxy(value),
            ),
            None,
        ));
    }

    if let Some((name, value)) = &container_proxy {
        if let Some(proxy) = proxy_host_of(value).filter(|p| is_proxy_loopback_host(&p.host)) {
            let source = if from_config {
                "in config.env"
            } else {
                "from your shell"
            };
            findings.push(Finding::new(
                "outbound-proxy-loopback",
                Level::Warn,
                format!(
                    "{name} {source} is {}, this server's loopback address. Inside OneUptime's containers that address is the container itself, so every request they send to the internet fails. Name the proxy by an address the containers reach, such as this server's own address, then run npm start again. See {OUTBOUND_PROXY_DOCS_URL}",
                    proxy.shown,
                ),
                None,
            ));
        }
    }

    findings.extend(daemon_proxy_findings(
        process,
        settings,
        runner,
        "npm start",
    ));
    findings
}

// ============================================================================
// Preflight.js::portFindings
// ============================================================================

#[derive(Debug, Clone)]
struct PublishedPortSpec {
    service: &'static str,
    target: Option<u16>,
    setting: Option<&'static str>,
    example: Option<&'static str>,
    purpose: &'static str,
    or_else: Option<&'static str>,
}

const PUBLISHED_PORTS: [PublishedPortSpec; 7] = [
    PublishedPortSpec {
        service: "ingress",
        target: Some(7849),
        setting: Some("ONEUPTIME_HTTP_PORT"),
        example: Some("8080"),
        purpose: "OneUptime's ingress needs it",
        or_else: None,
    },
    PublishedPortSpec {
        service: "ingress",
        target: Some(7850),
        setting: Some("STATUS_PAGE_HTTPS_PORT"),
        example: Some("8443"),
        purpose: "OneUptime's ingress serves HTTPS on it",
        or_else: None,
    },
    PublishedPortSpec {
        service: "ingress",
        target: Some(4317),
        setting: Some("ONEUPTIME_OTLP_GRPC_PORT"),
        example: Some("14317"),
        purpose: "OneUptime's ingress takes OTLP over gRPC on it",
        or_else: Some("Or leave ONEUPTIME_OTLP_GRPC_PORT empty to close OneUptime's, if your exporters send OTLP over HTTP."),
    },
    PublishedPortSpec {
        service: "ingress",
        target: Some(7848),
        setting: None,
        example: None,
        purpose: "OneUptime's ingress takes this server's own requests on it while INGRESS_PROXY_PROTOCOL is set",
        or_else: Some("Or, with no load balancer in front that sends the PROXY protocol, leave INGRESS_PROXY_PROTOCOL empty in config.env."),
    },
    PublishedPortSpec {
        service: "postgres",
        target: Some(5432),
        setting: Some("DATABASE_PUBLISHED_PORT"),
        example: Some("5401"),
        purpose: "OneUptime publishes PostgreSQL there for npm run backup",
        or_else: None,
    },
    PublishedPortSpec {
        service: "probe-1",
        target: None,
        setting: Some("GLOBAL_PROBE_1_PORT"),
        example: Some("3884"),
        purpose: "the bundled probe listens on it",
        or_else: None,
    },
    PublishedPortSpec {
        service: "probe-2",
        target: None,
        setting: Some("GLOBAL_PROBE_2_PORT"),
        example: Some("3885"),
        purpose: "the second bundled probe listens on it",
        or_else: None,
    },
];

/// A port published by a rendered Compose service.
#[derive(Debug, Clone)]
pub struct PublishedPort {
    /// Compose service name.
    pub service: String,
    /// Host bind IP (`""` for all addresses).
    pub address: String,
    /// Host port number.
    pub port: u16,
    setting: Option<String>,
    example: Option<String>,
    purpose: String,
    or_else: Option<String>,
}

/// Computes services started (including transitive `depends_on`) (`Preflight.js::servicesToStart`).
pub fn services_to_start(config: &Value, requested: Option<&str>) -> Vec<String> {
    let Some(services) = config.get("services").and_then(Value::as_object) else {
        return Vec::new();
    };
    let names: Vec<&str> = requested
        .unwrap_or_default()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .collect();
    if names.is_empty() {
        return services.keys().cloned().collect();
    }
    let mut wanted = Vec::new();
    fn visit(name: &str, services: &serde_json::Map<String, Value>, wanted: &mut Vec<String>) {
        if wanted.iter().any(|w| w == name) || !services.contains_key(name) {
            return;
        }
        wanted.push(name.to_string());
        if let Some(depends) = services.get(name).and_then(|s| s.get("depends_on")) {
            if let Some(arr) = depends.as_array() {
                for dep in arr.iter().filter_map(Value::as_str) {
                    visit(dep, services, wanted);
                }
            } else if let Some(obj) = depends.as_object() {
                for dep in obj.keys() {
                    visit(dep, services, wanted);
                }
            }
        }
    }
    for name in names {
        visit(name, services, &mut wanted);
    }
    wanted
}

/// Extracts published host ports from rendered `docker compose config --format json`.
pub fn published_ports_of(config: &Value, services: &[String]) -> Vec<PublishedPort> {
    let Some(rendered) = config.get("services").and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for name in services {
        let Some(service) = rendered.get(name) else {
            continue;
        };
        if service.get("network_mode").and_then(Value::as_str) == Some("host") {
            let spec = PUBLISHED_PORTS
                .iter()
                .find(|s| s.service == name && s.target.is_none());
            let port = service
                .get("environment")
                .and_then(|env| env.get("PORT"))
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                })
                .and_then(|p| u16::try_from(p).ok())
                .filter(|&p| p > 0);
            if let (Some(spec), Some(port)) = (spec, port) {
                found.push(PublishedPort {
                    service: name.clone(),
                    address: String::new(),
                    port,
                    setting: spec.setting.map(str::to_string),
                    example: spec.example.map(str::to_string),
                    purpose: spec.purpose.to_string(),
                    or_else: spec.or_else.map(str::to_string),
                });
            }
            continue;
        }
        let Some(ports) = service.get("ports").and_then(Value::as_array) else {
            continue;
        };
        for published in ports {
            let port = published
                .get("published")
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                })
                .and_then(|p| u16::try_from(p).ok())
                .filter(|&p| p > 0);
            let Some(port) = port else {
                continue;
            };
            let target = published
                .get("target")
                .and_then(|v| {
                    v.as_u64()
                        .or_else(|| v.as_str().and_then(|s| s.trim().parse().ok()))
                })
                .and_then(|p| u16::try_from(p).ok());
            let spec = PUBLISHED_PORTS
                .iter()
                .find(|s| s.service == name && (s.target.is_none() || s.target == target));
            let address = published
                .get("host_ip")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            found.push(PublishedPort {
                service: name.clone(),
                address,
                port,
                setting: spec.and_then(|s| s.setting).map(str::to_string),
                example: spec.and_then(|s| s.example).map(str::to_string),
                purpose: spec.map_or_else(
                    || format!("the {name} service publishes it"),
                    |s| s.purpose.to_string(),
                ),
                or_else: spec.and_then(|s| s.or_else).map(str::to_string),
            });
        }
    }
    found
}

/// Parses running service names and published ports from `docker compose ps --format json`.
pub fn running_services_of(output: &str) -> (Vec<String>, Vec<u16>) {
    let text = output.trim();
    if text.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let containers: Vec<Value> = match serde_json::from_str::<Value>(text) {
        Ok(Value::Array(items)) => items,
        Ok(item) => vec![item],
        Err(_) => text
            .split('\n')
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .collect(),
    };
    let mut services = Vec::new();
    let mut ports = Vec::new();
    for container in containers {
        let state = container
            .get("State")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_ascii_lowercase();
        if state != "running" {
            continue;
        }
        if let Some(service) = container.get("Service").and_then(Value::as_str) {
            if !service.is_empty() {
                services.push(service.to_string());
            }
        }
        if let Some(publishers) = container.get("Publishers").and_then(Value::as_array) {
            for publisher in publishers {
                if let Some(port) = publisher
                    .get("PublishedPort")
                    .and_then(Value::as_u64)
                    .and_then(|p| u16::try_from(p).ok())
                    .filter(|&p| p > 0)
                {
                    ports.push(port);
                }
            }
        }
    }
    (services, ports)
}

/// Probes whether something is accepting TCP connections at `host:port` (`defaultIsPortInUse`).
pub fn default_is_port_in_use(host: &str, port: u16) -> Option<bool> {
    let addr: SocketAddr = if let Ok(ip) = host.parse::<IpAddr>() {
        SocketAddr::new(ip, port)
    } else {
        (host, port).to_socket_addrs().ok()?.next()?
    };
    match TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
        Ok(_) => Some(true),
        Err(err) if err.kind() == std::io::ErrorKind::ConnectionRefused => Some(false),
        Err(_) => None,
    }
}

fn addresses_to_try(address: &str) -> Vec<String> {
    let text = address.trim();
    if EVERY_ADDRESS.contains(&text) {
        return vec!["127.0.0.1".to_string(), "::1".to_string()];
    }
    vec![text
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(text)
        .to_string()]
}

fn port_in_use_message(published: &PublishedPort, holders: &[String]) -> String {
    let where_str =
        if !published.address.is_empty() && !EVERY_ADDRESS.contains(&published.address.as_str()) {
            format!("Port {} of {}", published.port, published.address)
        } else {
            format!("Port {}", published.port)
        };
    let holder = if holders.is_empty() {
        "another program".to_string()
    } else {
        format!(
            "{} {}",
            if holders.len() == 1 {
                "the container"
            } else {
                "the containers"
            },
            listed(holders),
        )
    };
    let that = if holders.is_empty() {
        "that program"
    } else if holders.len() == 1 {
        "that container"
    } else {
        "those containers"
    };
    let or_else = published
        .or_else
        .as_deref()
        .map(|s| format!(" {s}"))
        .unwrap_or_default();
    let fix = match (&published.setting, &published.example) {
        (Some(setting), Some(example)) => format!(
            "Stop {that}, or set {setting} in config.env to a free port, such as {setting}={example}.{or_else}"
        ),
        _ => format!("Stop {that}, then run npm start again.{or_else}"),
    };
    format!(
        "{where_str} is already in use by {holder}, and {}. {fix}",
        published.purpose
    )
}

/// Checks every published port in `config` is free or held by this install (`Preflight.js::portFindings`).
pub fn port_findings(
    runner: &dyn Runner,
    folder: &Path,
    env: &Environment,
    config: Option<&Value>,
    is_port_in_use: &dyn Fn(&str, u16) -> Option<bool>,
) -> Vec<Finding> {
    let Some(config) = config else {
        return Vec::new();
    };
    let services = services_to_start(config, env.get("npm_config_services"));
    let published = published_ports_of(config, &services);
    if published.is_empty() {
        return Vec::new();
    }
    let running = runner.run(&compose(folder, env, &words(&["ps", "--format", "json"])));
    let (our_services, our_ports) = if running.succeeded() {
        running_services_of(&running.stdout)
    } else {
        (Vec::new(), Vec::new())
    };
    let mut findings = Vec::new();
    let mut busy = Vec::new();
    let mut any_ours = false;
    for port in &published {
        let host_network = config
            .get("services")
            .and_then(|s| s.get(&port.service))
            .and_then(|s| s.get("network_mode"))
            .and_then(Value::as_str)
            == Some("host");
        let is_ours = our_services.iter().any(|s| s == &port.service)
            && (our_ports.contains(&port.port) || host_network);
        if is_ours {
            any_ours = true;
            continue;
        }
        let in_use = addresses_to_try(&port.address)
            .iter()
            .any(|addr| is_port_in_use(addr, port.port) == Some(true));
        if in_use {
            busy.push(port);
        }
    }
    for port in &busy {
        let filter = format!("publish={}", port.port);
        let holders = runner.run(
            &Command::new(
                "docker",
                ["ps", "--filter", filter.as_str(), "--format", "{{.Names}}"],
            )
            .cwd(folder.to_path_buf()),
        );
        let names: Vec<String> = if holders.succeeded() {
            holders
                .stdout
                .trim()
                .split('\n')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        } else {
            Vec::new()
        };
        findings.push(Finding::new(
            "port-in-use",
            Level::Fix,
            port_in_use_message(port, &names),
            None,
        ));
    }
    if busy.is_empty() {
        let mut numbers: Vec<u16> = published.iter().map(|p| p.port).collect();
        numbers.sort_unstable();
        numbers.dedup();
        let number_strings: Vec<String> = numbers.iter().map(u16::to_string).collect();
        let one = numbers.len() == 1;
        findings.push(Finding::ok(
            "ports-free",
            format!(
                "{} {} {} free{}.",
                if one { "Port" } else { "Ports" },
                listed(&number_strings),
                if one { "is" } else { "are" },
                if any_ours {
                    " or used by this OneUptime"
                } else {
                    ""
                },
            ),
        ));
    }
    findings
}

// ============================================================================
// ScaleTiers.js
// ============================================================================

const ELSEWHERE_SETTING: &str = "ONEUPTIME_TIERS_ON_OTHER_HOSTS";
const SCALE_OVERLAY: &str = "docker-compose.scale.yml";
const BASE_COMPOSE_FILE: &str = "docker-compose.yml";

const QUEUE_NAMES: [&str; 13] = [
    "Workflow",
    "Worker",
    "WorkerCritical",
    "WorkerNotifications",
    "Telemetry",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "SessionReplay",
    "Runbook",
    "MarketingEvent",
    "AIInvestigation",
    "RecordCreatedFollowUp",
    "AuditLogWrite",
];

const CRITICAL_QUEUE_NAMES: [&str; 4] = [
    "WorkerCritical",
    "MonitorIngest",
    "TelemetryMonitorEvaluation",
    "RecordCreatedFollowUp",
];

fn queues_of_entry(entry: &str) -> Option<Vec<&'static str>> {
    let name = entry.to_ascii_lowercase();
    if name == "all" {
        return Some(QUEUE_NAMES.to_vec());
    }
    if name == "critical" {
        return Some(CRITICAL_QUEUE_NAMES.to_vec());
    }
    QUEUE_NAMES
        .iter()
        .copied()
        .find(|q| q.to_ascii_lowercase() == name)
        .map(|q| vec![q])
}

/// Returns critical queues excluded by `WORKER_QUEUES` (`ScaleTiers.js::criticalQueuesLeftOut`).
pub fn critical_queues_left_out(value: &str) -> Vec<&'static str> {
    let mut named: Vec<&'static str> = Vec::new();
    let mut excluded: Vec<&'static str> = Vec::new();
    let mut is_including = false;
    for raw in value.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let (is_exclusion, body) = match raw.strip_prefix('-') {
            Some(rest) => (true, rest.trim()),
            None => (false, raw),
        };
        let Some(queues) = queues_of_entry(body) else {
            continue;
        };
        if !is_exclusion {
            is_including = true;
            named.extend(queues);
        } else {
            excluded.extend(queues);
        }
    }
    CRITICAL_QUEUE_NAMES
        .iter()
        .copied()
        .filter(|q| excluded.contains(q) || (is_including && !named.contains(q)))
        .collect()
}

fn url_hostname_of(address: &str) -> String {
    Url::parse(address.trim())
        .ok()
        .and_then(|u| u.host_str().map(str::to_ascii_lowercase))
        .unwrap_or_default()
}

#[derive(Debug, Clone, Copy)]
struct ScaleTierSpec {
    service: &'static str,
    setting: &'static str,
    replicas: Option<&'static str>,
    hands: &'static str,
    would: &'static str,
    does: &'static str,
    instead: &'static str,
    elsewhere: &'static str,
}

impl ScaleTierSpec {
    fn hands_work(self, value: &str) -> bool {
        match self.service {
            "worker" => value.eq_ignore_ascii_case("true"),
            "critical-worker" => !critical_queues_left_out(value).is_empty(),
            "telemetry-writer" => url_hostname_of(value) == "telemetry-writer",
            "pgbouncer" => value.eq_ignore_ascii_case("pgbouncer"),
            _ => false,
        }
    }
}

const SCALE_TIERS: [ScaleTierSpec; 4] = [
    ScaleTierSpec {
        service: "worker",
        setting: "DISABLE_QUEUE_WORKERS",
        replicas: Some("WORKER_REPLICAS"),
        hands: "leaves the queues to worker containers",
        would: "nothing would send notifications, run scheduled jobs or process probe results and telemetry",
        does: "nothing sends notifications, runs scheduled jobs or processes probe results and telemetry",
        instead: "set DISABLE_QUEUE_WORKERS=false, so the app works the queues",
        elsewhere: "If the workers run on another server and share this one's Valkey",
    },
    ScaleTierSpec {
        service: "critical-worker",
        setting: "WORKER_QUEUES",
        replicas: Some("CRITICAL_WORKER_REPLICAS"),
        hands: "leaves on-call paging and the probes' results to critical-worker containers",
        would: "nothing would page the on-call, open incidents from the probes' results or evaluate telemetry monitors",
        does: "nothing pages the on-call, opens incidents from the probes' results or evaluates telemetry monitors",
        instead: "empty WORKER_QUEUES, so the app and the workers work every queue",
        elsewhere: "If the critical workers run on another server and share this one's Valkey",
    },
    ScaleTierSpec {
        service: "telemetry-writer",
        setting: "TELEMETRY_WRITER_URL",
        replicas: Some("TELEMETRY_WRITER_REPLICAS"),
        hands: "sends telemetry's ClickHouse inserts to telemetry-writer containers",
        would: "logs, traces and metrics would not be stored",
        does: "logs, traces and metrics are not stored",
        instead: "empty TELEMETRY_WRITER_URL, so the app writes them to ClickHouse",
        elsewhere: "If the telemetry writers run on another server",
    },
    ScaleTierSpec {
        service: "pgbouncer",
        setting: "DATABASE_HOST",
        replicas: None,
        hands: "connects OneUptime to PostgreSQL through a pgbouncer container",
        would: "OneUptime could not reach its database",
        does: "OneUptime cannot reach its database",
        instead: "set DATABASE_HOST=postgres and DATABASE_PORT=5432, so OneUptime connects to PostgreSQL",
        elsewhere: "If PgBouncer runs on another server",
    },
];

fn elsewhere_tiers_of(env: &Environment) -> (Vec<String>, Vec<String>) {
    let known: Vec<&str> = SCALE_TIERS.iter().map(|t| t.service).collect();
    let names: Vec<String> = env
        .get(ELSEWHERE_SETTING)
        .unwrap_or_default()
        .trim()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect();
    let tiers = names
        .iter()
        .filter(|n| known.contains(&n.as_str()))
        .cloned()
        .collect();
    let unknown = names
        .into_iter()
        .filter(|n| !known.contains(&n.as_str()))
        .collect();
    (tiers, unknown)
}

fn compose_settings_for_tiers(env: &Environment, services: &[&str]) -> Vec<String> {
    if services.is_empty() {
        return Vec::new();
    }
    let separator = env.or("COMPOSE_PATH_SEPARATOR", ":");
    let named = env.get("COMPOSE_FILE").map(str::trim).unwrap_or_default();
    let mut files: Vec<String> = if named.is_empty() {
        vec![BASE_COMPOSE_FILE.to_string()]
    } else {
        named
            .split(separator.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect()
    };
    let mut settings = Vec::new();
    let has_overlay = files
        .iter()
        .any(|f| crate::compose::file_name_of(f) == SCALE_OVERLAY);
    if !has_overlay {
        let base = files
            .iter()
            .position(|f| crate::compose::file_name_of(f) == BASE_COMPOSE_FILE);
        let at = base.map_or(files.len(), |idx| idx + 1);
        files.insert(at, SCALE_OVERLAY.to_string());
        settings.push(format!("COMPOSE_FILE={}", files.join(separator.as_str())));
    }
    let mut profiles: Vec<String> = env
        .get("COMPOSE_PROFILES")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    let missing: Vec<&str> = services
        .iter()
        .copied()
        .filter(|s| !profiles.iter().any(|p| p == s))
        .collect();
    if !missing.is_empty() {
        profiles.extend(missing.iter().map(|s| (*s).to_string()));
        settings.push(format!("COMPOSE_PROFILES={}", profiles.join(",")));
    }
    settings
}

fn scale_tier_fix_for(tier: ScaleTierSpec, settings: &[String]) -> String {
    let add = if !settings.is_empty() {
        format!("Add {} to config.env", listed(settings))
    } else {
        "Name it in COMPOSE_FILE and COMPOSE_PROFILES in config.env".to_string()
    };
    format!(
        "{add}, or {}. {}, set {ELSEWHERE_SETTING}={}.",
        tier.instead, tier.elsewhere, tier.service
    )
}

/// Checks scale-tier configuration against rendered Compose services (`ScaleTiers.js::startFindings`).
pub fn scale_tier_start_findings(env: &Environment, config: &Value) -> Vec<Finding> {
    let services = config.get("services").and_then(Value::as_object);
    let (elsewhere, unknown) = elsewhere_tiers_of(env);
    let mut findings = Vec::new();
    if !unknown.is_empty() {
        findings.push(Finding::new(
            "scale-tier-unknown",
            Level::Warn,
            format!(
                "{ELSEWHERE_SETTING} in config.env names {}, which {} of the scale overlay: name worker, critical-worker, telemetry-writer or pgbouncer.",
                listed(&unknown),
                if unknown.len() == 1 { "is no tier" } else { "are no tiers" },
            ),
            None,
        ));
    }
    let handed: Vec<(ScaleTierSpec, String, bool)> = SCALE_TIERS
        .iter()
        .copied()
        .filter_map(|tier| {
            let value = env.get(tier.setting).map(str::trim).unwrap_or_default();
            tier.hands_work(value).then(|| {
                let is_elsewhere = elsewhere.iter().any(|name| name == tier.service);
                (tier, value.to_string(), is_elsewhere)
            })
        })
        .collect();
    let missing_services: Vec<&str> = handed
        .iter()
        .filter(|(tier, _, is_elsewhere)| {
            !is_elsewhere && services.is_none_or(|map| !map.contains_key(tier.service))
        })
        .map(|(tier, _, _)| tier.service)
        .collect();
    let suggested = compose_settings_for_tiers(env, &missing_services);
    let mut running: Vec<&str> = Vec::new();

    for (tier, value, is_elsewhere) in &handed {
        if *is_elsewhere {
            continue;
        }
        let service = services.and_then(|map| map.get(tier.service));
        let Some(service) = service else {
            findings.push(Finding::new(
                "scale-tier-missing",
                Level::Fix,
                format!(
                    "{}={value} {}, and none would run: this Compose project has no {} service, so {}. {}",
                    tier.setting,
                    tier.hands,
                    tier.service,
                    tier.would,
                    scale_tier_fix_for(*tier, &suggested),
                ),
                None,
            ));
            continue;
        };
        let replicas = service
            .get("deploy")
            .and_then(|d| d.get("replicas"))
            .and_then(|r| {
                r.as_u64()
                    .or_else(|| r.as_str().and_then(|s| s.trim().parse().ok()))
            })
            .unwrap_or(1);
        if replicas < 1 {
            let reason = match tier.replicas {
                Some(rep) => format!("{rep} is 0"),
                None => format!("the {} service has no replicas", tier.service),
            };
            let rep_fix = match tier.replicas {
                Some(rep) => format!("Set {rep} to 1 or more in config.env"),
                None => format!("Give the {} service a replica", tier.service),
            };
            findings.push(Finding::new(
                "scale-tier-zero-replicas",
                Level::Fix,
                format!(
                    "{}={value} {}, and none would run: {reason}, so {}. {rep_fix}, or {}.",
                    tier.setting, tier.hands, tier.would, tier.instead
                ),
                None,
            ));
        } else {
            running.push(tier.service);
        }
    }

    if !running.is_empty() {
        let one = running.len() == 1;
        findings.push(Finding::ok(
            "scale-tiers-ok",
            format!(
                "The {} {} that config.env hands work to {} with OneUptime.",
                listed(&running),
                if one { "service" } else { "services" },
                if one { "starts" } else { "start" },
            ),
        ));
    }

    let away: Vec<&str> = handed
        .iter()
        .filter(|(_, _, is_elsewhere)| *is_elsewhere)
        .map(|(tier, _, _)| tier.service)
        .collect();
    if !away.is_empty() {
        let one = away.len() == 1;
        findings.push(Finding::ok(
            "scale-tiers-elsewhere",
            format!(
                "{} {} on another server, as {ELSEWHERE_SETTING} says, so npm start does not look for {} here.",
                listed(&away),
                if one { "runs" } else { "run" },
                if one { "it" } else { "them" },
            ),
        ));
    }

    findings
}

/// Doctor check for running scale tiers (`ScaleTiers.js::runningFindings`).
pub fn scale_tier_running_findings(
    env: &Environment,
    services_output: &str,
    containers: &[Value],
    runner: Option<&dyn Runner>,
    folder: &Path,
) -> Vec<Finding> {
    let services: Vec<&str> = services_output
        .split('\n')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let (elsewhere, unknown) = elsewhere_tiers_of(env);
    let mut findings = Vec::new();
    if !unknown.is_empty() {
        findings.push(Finding::new(
            "scale-tier-unknown",
            Level::Warn,
            format!(
                "{ELSEWHERE_SETTING} in config.env names {}, which {} of the scale overlay: name worker, critical-worker, telemetry-writer or pgbouncer.",
                listed(&unknown),
                if unknown.len() == 1 { "is no tier" } else { "are no tiers" },
            ),
            None,
        ));
    }
    let missing: Vec<(ScaleTierSpec, String)> = SCALE_TIERS
        .iter()
        .copied()
        .filter_map(|tier| {
            let value = env.get(tier.setting).map(str::trim).unwrap_or_default();
            if !tier.hands_work(value)
                || elsewhere.iter().any(|name| name == tier.service)
                || services.contains(&tier.service)
            {
                return None;
            }
            Some((tier, value.to_string()))
        })
        .collect();
    let missing_names: Vec<&str> = missing.iter().map(|(t, _)| t.service).collect();
    let suggested = compose_settings_for_tiers(env, &missing_names);

    let runs = |service: &str| -> bool {
        let listed_running = containers.iter().any(|c| {
            c.get("Service").and_then(Value::as_str) == Some(service)
                && c.get("State")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("running"))
        });
        if listed_running {
            return true;
        }
        let Some(runner) = runner else {
            return false;
        };
        let wd = format!(
            "label=com.docker.compose.project.working_dir={}",
            folder.display()
        );
        let svc = format!("label=com.docker.compose.service={service}");
        let res = runner.run(&Command::new(
            "docker",
            [
                "ps",
                "--quiet",
                "--filter",
                wd.as_str(),
                "--filter",
                svc.as_str(),
            ],
        ));
        res.succeeded() && !res.stdout.trim().is_empty()
    };

    for (tier, value) in missing {
        if runs(tier.service) {
            let mut finding = Finding::warn(
                "scale-tier-left-out",
                format!(
                    "{} containers run, and {}={value} hands them work, but COMPOSE_FILE and COMPOSE_PROFILES in config.env leave the {} service out: the next npm start or npm run update stops before it starts anything.",
                    tier.service, tier.setting, tier.service
                ),
                format!("Add {} to config.env, then run npm start.", listed(&suggested)),
            );
            finding.component = Some(tier.service.to_string());
            findings.push(finding);
        } else {
            let mut finding = Finding::fix(
                "scale-tier-not-running",
                format!(
                    "{}={value} {}, and none runs: this Compose project has no {} service, so {}.",
                    tier.setting, tier.hands, tier.service, tier.does
                ),
                format!(
                    "{} Then run npm start.",
                    scale_tier_fix_for(tier, &suggested)
                ),
            );
            finding.component = Some(tier.service.to_string());
            findings.push(finding);
        }
    }

    findings
}

// ============================================================================
// Preflight.js::sslFindings
// ============================================================================

/// Validates Let's Encrypt email and account key when `PROVISION_SSL=true` (`Preflight.js::sslFindings`).
pub fn ssl_findings(settings: &Settings) -> Vec<Finding> {
    if settings.trimmed("PROVISION_SSL") != "true" {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let email = settings.trimmed("LETS_ENCRYPT_NOTIFICATION_EMAIL");
    let account_key = settings.trimmed("LETS_ENCRYPT_ACCOUNT_KEY");
    if email.is_empty() {
        findings.push(Finding::new(
            "lets-encrypt-email-missing",
            Level::Warn,
            format!(
                "PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} is empty. Set it to an email address you monitor so Let's Encrypt can send certificate renewal and expiry notices."
            ),
            None,
        ));
    } else if !is_valid_lets_encrypt_email(&email) {
        findings.push(Finding::new(
            "lets-encrypt-email-invalid",
            Level::Warn,
            format!(
                "PROVISION_SSL=true, but LETS_ENCRYPT_NOTIFICATION_EMAIL in {CONFIG_FILE} is {email}, which Let's Encrypt rejects as an invalid contact address. Set it to a real email address you monitor (or leave it empty)."
            ),
            None,
        ));
    }
    if !account_key.is_empty()
        && !is_placeholder_value(&account_key)
        && !is_valid_lets_encrypt_account_key(&account_key)
    {
        findings.push(Finding::new(
            "lets-encrypt-account-key-invalid",
            Level::Warn,
            format!(
                "PROVISION_SSL=true, but LETS_ENCRYPT_ACCOUNT_KEY in {CONFIG_FILE} is not a valid base64-encoded PEM private key. Clear LETS_ENCRYPT_ACCOUNT_KEY= so OneUptime makes its own key and keeps it in its database, or set it to a base64-encoded PEM key."
            ),
            None,
        ));
    }
    findings
}

// ============================================================================
// X.509 / PEM Helpers (shared by TrustedCaCertificates & OwnCertificate)
// ============================================================================

const BEGIN_CERT: &str = "-----BEGIN CERTIFICATE-----";
const END_CERT: &str = "-----END CERTIFICATE-----";
const ENCRYPTED_KEY_MARKERS: [&str; 2] = [
    "-----BEGIN ENCRYPTED PRIVATE KEY-----",
    "Proc-Type: 4,ENCRYPTED",
];

fn certificate_blocks(text: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut at = 0;
    while let Some(found) = text[at..].find(BEGIN_CERT) {
        let begin = at + found;
        let body_start = begin + BEGIN_CERT.len();
        let body = text[body_start..]
            .find(END_CERT)
            .map(|len| &text[body_start..body_start + len])
            .filter(|body| {
                !body.is_empty()
                    && body.chars().all(|c| {
                        c.is_ascii_alphanumeric() || "+/=".contains(c) || c.is_whitespace()
                    })
            });
        match body {
            Some(body) => {
                blocks.push(body);
                at = body_start + body.len() + END_CERT.len();
            }
            None => at = begin + 1,
        }
    }
    blocks
}

fn has_private_key_marker(text: &str) -> bool {
    let mut at = 0;
    while let Some(found) = text[at..].find("-----BEGIN ") {
        let start = at + found + "-----BEGIN ".len();
        let label: String = text[start..]
            .chars()
            .take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == ' ')
            .collect();
        let rest = &text[start + label.len()..];
        if label.ends_with("PRIVATE KEY") && rest.starts_with("-----") {
            return true;
        }
        at = start;
    }
    false
}

#[derive(Debug, Clone)]
struct ParsedCert {
    der: Vec<u8>,
    subject: String,
    valid_from: DateTime<Utc>,
    valid_to: DateTime<Utc>,
    dns_names: Vec<String>,
    ip_names: Vec<Vec<u8>>,
    shown_names: Vec<String>,
    common_names: Vec<String>,
    issuer_org: Option<String>,
    issuer_cn: Option<String>,
}

fn shown_ip_bytes(bytes: &[u8]) -> String {
    match bytes.len() {
        4 => bytes
            .iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join("."),
        16 => bytes
            .chunks(2)
            .map(|pair| format!("{:X}", u16::from_be_bytes([pair[0], pair[1]])))
            .collect::<Vec<_>>()
            .join(":"),
        len => format!("<invalid length={len}>"),
    }
}

fn parse_cert_body(body: &str) -> Option<ParsedCert> {
    let b64: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    let der = STANDARD.decode(b64).ok()?;
    let (_, cert) = X509Certificate::from_der(&der).ok()?;
    let mut dns_names = Vec::new();
    let mut ip_names = Vec::new();
    let mut shown_names = Vec::new();
    if let Ok(Some(san)) = cert.subject_alternative_name() {
        for name in &san.value.general_names {
            match name {
                GeneralName::DNSName(dns) => {
                    dns_names.push((*dns).to_string());
                    shown_names.push((*dns).to_string());
                }
                GeneralName::IPAddress(bytes) => {
                    ip_names.push(bytes.to_vec());
                    shown_names.push(shown_ip_bytes(bytes));
                }
                _ => {}
            }
        }
    }
    let common_names: Vec<String> = cert
        .subject()
        .iter_common_name()
        .filter_map(|v| v.as_str().ok().map(str::to_string))
        .collect();
    let issuer_org = cert
        .issuer()
        .iter_organization()
        .filter_map(|v| v.as_str().ok().map(str::to_string))
        .next();
    let issuer_cn = cert
        .issuer()
        .iter_common_name()
        .filter_map(|v| v.as_str().ok().map(str::to_string))
        .next();
    let subject = cert.subject().to_string();
    let valid_from = DateTime::from_timestamp(cert.validity().not_before.timestamp(), 0)
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let valid_to = DateTime::from_timestamp(cert.validity().not_after.timestamp(), 0)
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    Some(ParsedCert {
        der,
        subject,
        valid_from,
        valid_to,
        dns_names,
        ip_names,
        shown_names,
        common_names,
        issuer_org,
        issuer_cn,
    })
}

fn day_of(date: DateTime<Utc>) -> String {
    date.format("%Y-%m-%d").to_string()
}

fn equal_nocase(pattern: &[u8], subject: &[u8]) -> bool {
    pattern.len() == subject.len()
        && pattern
            .iter()
            .zip(subject)
            .all(|(l, r)| *l != 0 && l.eq_ignore_ascii_case(r))
}

fn valid_star(pattern: &[u8]) -> Option<usize> {
    let mut star = None;
    let mut label_start = true;
    let mut hyphen = false;
    let mut idna = false;
    let mut dots = 0;
    for (i, byte) in pattern.iter().enumerate() {
        match byte {
            b'*' => {
                let at_end = i == pattern.len() - 1 || pattern[i + 1] == b'.';
                if star.is_some() || idna || dots > 0 || (!label_start && !at_end) {
                    return None;
                }
                star = Some(i);
                label_start = false;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => {
                if label_start
                    && pattern[i..].len() >= 4
                    && pattern[i..i + 4].eq_ignore_ascii_case(b"xn--")
                {
                    idna = true;
                }
                hyphen = false;
                label_start = false;
            }
            b'.' => {
                if hyphen || label_start {
                    return None;
                }
                label_start = true;
                idna = false;
                dots += 1;
            }
            b'-' => {
                if label_start {
                    return None;
                }
                hyphen = true;
            }
            _ => return None,
        }
    }
    if label_start || hyphen || dots < 2 {
        return None;
    }
    star
}

fn matches_host(pattern: &[u8], subject: &[u8]) -> bool {
    let star = if subject.len() > 1 && subject[0] == b'.' {
        None
    } else {
        valid_star(pattern)
    };
    let Some(star) = star else {
        return equal_nocase(pattern, subject);
    };
    let (prefix, suffix) = (&pattern[..star], &pattern[star + 1..]);
    if subject.len() < prefix.len() + suffix.len()
        || !equal_nocase(prefix, &subject[..prefix.len()])
        || !equal_nocase(&subject[subject.len() - suffix.len()..], suffix)
    {
        return false;
    }
    let matched = &subject[prefix.len()..subject.len() - suffix.len()];
    let whole_label = prefix.is_empty() && suffix.first() == Some(&b'.');
    if !whole_label && subject.len() >= 4 && subject[..4].eq_ignore_ascii_case(b"xn--") {
        return false;
    }
    if matched == b"*" {
        return true;
    }
    matched
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

impl ParsedCert {
    fn names(&self) -> Vec<String> {
        if !self.shown_names.is_empty() {
            return self.shown_names.clone();
        }
        self.common_names
            .first()
            .map(|n| n.trim().to_string())
            .filter(|n| !n.is_empty())
            .into_iter()
            .collect()
    }

    fn issuer(&self) -> String {
        [&self.issuer_org, &self.issuer_cn]
            .into_iter()
            .flatten()
            .map(|s| s.trim().to_string())
            .find(|s| !s.is_empty())
            .unwrap_or_else(|| "an unnamed issuer".to_string())
    }

    fn covers(&self, hostname: &str) -> bool {
        let bare = hostname
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(hostname);
        if let Ok(ip) = bare.parse::<IpAddr>() {
            let bytes = match ip {
                IpAddr::V4(v4) => v4.octets().to_vec(),
                IpAddr::V6(v6) => v6.octets().to_vec(),
            };
            return self.ip_names.contains(&bytes);
        }
        let patterns = if self.dns_names.is_empty() {
            &self.common_names
        } else {
            &self.dns_names
        };
        patterns
            .iter()
            .any(|p| matches_host(p.as_bytes(), bare.as_bytes()))
    }
}

fn expand_path(value: &str, cwd: &Path) -> PathBuf {
    if value == "~" || value.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            let rest = value.strip_prefix("~/").unwrap_or("");
            return if rest.is_empty() {
                PathBuf::from(home)
            } else {
                PathBuf::from(home).join(rest)
            };
        }
    }
    let path = Path::new(value);
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&cwd.join(path))
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn is_inside_folder(folder: &Path, file: &Path) -> bool {
    let folder = normalize_path(folder);
    let file = normalize_path(file);
    file != folder && file.starts_with(&folder)
}

// ============================================================================
// TrustedCaCertificates.js
// ============================================================================

/// Resolves `TRUSTED_CA_CERTIFICATES_FILE` relative to `cwd` (`TrustedCaCertificates.js`).
pub fn trusted_ca_file_of(settings: &Settings, cwd: &Path) -> Option<PathBuf> {
    let value = settings.trimmed("TRUSTED_CA_CERTIFICATES_FILE");
    (!value.is_empty()).then(|| expand_path(&value, cwd))
}

/// Validates the custom CA bundle referenced by `TRUSTED_CA_CERTIFICATES_FILE`.
pub fn trusted_ca_file_findings(
    settings: &Settings,
    cwd: &Path,
    now: DateTime<Utc>,
) -> Vec<Finding> {
    let value = settings.trimmed("TRUSTED_CA_CERTIFICATES_FILE");
    if value.is_empty() {
        return Vec::new();
    }
    let file = expand_path(&value, cwd);
    let file_str = file.display();
    let named = format!("TRUSTED_CA_CERTIFICATES_FILE={value} in {CONFIG_FILE}");
    let meta = match fs::metadata(&file) {
        Ok(meta) => meta,
        Err(error) => {
            let not_found = error.kind() == std::io::ErrorKind::NotFound;
            let (id, why) = if not_found {
                ("trusted-ca-file-missing", "does not exist".to_string())
            } else {
                (
                    "trusted-ca-file-inaccessible",
                    format!("cannot be read ({error})"),
                )
            };
            return vec![Finding::fix(
                id,
                format!("{named} names {file_str}, which {why}: Docker Compose would not start OneUptime's containers."),
                format!("Put the PEM file of your certificate authorities at {file_str}, or set TRUSTED_CA_CERTIFICATES_FILE to where it is, or empty, in {CONFIG_FILE}. Then run npm start. See {TRUSTED_CA_DOCS_URL}"),
            )];
        }
    };
    if !meta.is_file() {
        return vec![Finding::fix(
            "trusted-ca-file-not-a-file",
            format!("{named} names {file_str}, which is not a file."),
            format!("Set TRUSTED_CA_CERTIFICATES_FILE to the PEM file of your certificate authorities itself, then run npm start. See {TRUSTED_CA_DOCS_URL}"),
        )];
    }
    let pem = match fs::read_to_string(&file) {
        Ok(pem) => pem,
        Err(error) => {
            return vec![Finding::warn(
                "trusted-ca-file-unreadable",
                format!("{named} names {file_str}, which this user cannot read ({error}), so it was not checked."),
                format!("Make it readable by everyone (chmod 644 {file_str}): certificate authorities' certificates are public."),
            )];
        }
    };
    let blocks = certificate_blocks(&pem);
    let mut certs = Vec::new();
    let mut unreadable = 0usize;
    for body in blocks {
        match parse_cert_body(body) {
            Some(cert) => certs.push(cert),
            None => unreadable += 1,
        }
    }
    if certs.is_empty() {
        return vec![Finding::fix(
            "trusted-ca-file-no-certificate",
            format!("{named} names {file_str}, which holds no certificate in PEM form (-----BEGIN CERTIFICATE-----), so OneUptime would trust nothing more."),
            format!("Put your certificate authorities' certificates in it as PEM. One in DER form converts with: openssl x509 -inform der -in ca.crt -out ca.pem. Then run npm start. See {TRUSTED_CA_DOCS_URL}"),
        )];
    }
    let mut findings = Vec::new();
    if unreadable > 0 {
        let block_word = if unreadable == 1 { "block" } else { "blocks" };
        let verb = if unreadable == 1 {
            "is not one"
        } else {
            "are not certificates"
        };
        findings.push(Finding::warn(
            "trusted-ca-file-invalid-certificates",
            format!(
                "{file_str} holds {unreadable} {block_word} marked as a certificate that {verb}: OneUptime trusts the {} it can read.",
                certs.len()
            ),
            format!("Check what was copied into {file_str}: openssl crl2pkcs7 -nocrl -certfile {file_str} | openssl pkcs7 -print_certs -noout lists what it holds."),
        ));
    }
    for cert in &certs {
        let days = (cert.valid_to - now)
            .num_milliseconds()
            .div_euclid(MILLIS_PER_DAY);
        if days < 0 {
            let mut finding = Finding::warn(
                "trusted-ca-certificate-expiry",
                format!(
                    "{}, a certificate authority in {file_str}, expired on {}: OneUptime refuses the servers it signed.",
                    cert.subject,
                    day_of(cert.valid_to)
                ),
                format!("Put its renewed certificate in {file_str}, then restart OneUptime: npm stop, then npm start."),
            );
            finding.component = Some(cert.subject.clone());
            findings.push(finding);
        } else if days <= TRUSTED_CA_EXPIRY_WARN_DAYS {
            let day_word = if days == 1 { "day" } else { "days" };
            let mut finding = Finding::warn(
                "trusted-ca-certificate-expiry",
                format!(
                    "{}, a certificate authority in {file_str}, expires on {}, in {days} {day_word}: OneUptime then refuses the servers it signed.",
                    cert.subject,
                    day_of(cert.valid_to)
                ),
                format!("Put its renewed certificate in {file_str} before then, and restart OneUptime: npm stop, then npm start."),
            );
            finding.component = Some(cert.subject.clone());
            findings.push(finding);
        }
    }
    if has_private_key_marker(&pem) {
        findings.push(Finding::warn(
            "trusted-ca-file-private-key",
            format!("{file_str} holds a private key besides certificates, and every OneUptime container TRUSTED_CA_CERTIFICATES_FILE reaches can read it."),
            format!("Keep only the certificate authorities' certificates in {file_str}, and the key elsewhere. Then restart OneUptime: npm stop, then npm start."),
        ));
    }
    if (meta.permissions().mode() & 0o004) == 0 {
        findings.push(Finding::warn(
            "trusted-ca-file-permissions",
            format!("{file_str} is not readable by every user of this server, and OneUptime's containers run as users of their own: the app, the global Runner and synthetic monitors' scripts would not trust its certificate authorities."),
            format!("Make it readable by everyone: chmod 644 {file_str}. Certificate authorities' certificates are public. Then restart OneUptime: npm stop, then npm start."),
        ));
    }
    if let Some(soonest) = certs.iter().map(|c| c.valid_to).min() {
        let noun = if certs.len() == 1 {
            "authority"
        } else {
            "authorities"
        };
        findings.push(Finding::ok(
            "trusted-ca-file-valid",
            format!(
                "OneUptime trusts {} certificate {noun} of your own, from {file_str} (TRUSTED_CA_CERTIFICATES_FILE); the first to expire does on {}.",
                certs.len(),
                day_of(soonest),
            ),
        ));
    }
    findings
}

/// Warns when `NODE_TLS_REJECT_UNAUTHORIZED=0` or `NODE_EXTRA_CA_CERTS` are set in `config.env`.
pub fn tls_setting_in_config_findings(settings: &Settings) -> Vec<Finding> {
    let mut findings = Vec::new();
    if settings.trimmed("NODE_TLS_REJECT_UNAUTHORIZED") == "0" {
        findings.push(Finding::warn(
            "insecure-tls-bypass",
            format!("NODE_TLS_REJECT_UNAUTHORIZED=0 in {CONFIG_FILE} has no effect: Docker Compose passes it to no OneUptime container, so they still verify every certificate. Set anywhere else, it turns TLS certificate verification off for every outbound HTTPS request (webhooks, SSO, email, cloud APIs and monitors)."),
            format!("Delete NODE_TLS_REJECT_UNAUTHORIZED from {CONFIG_FILE}. To trust your own certificate authority, put its PEM file on this server and name it in TRUSTED_CA_CERTIFICATES_FILE in {CONFIG_FILE}, then run npm start. See {TRUSTED_CA_DOCS_URL}"),
        ));
    }
    let extra = settings.trimmed("NODE_EXTRA_CA_CERTS");
    if !extra.is_empty() {
        findings.push(Finding::warn(
            "node-extra-ca-certs-in-config",
            format!("NODE_EXTRA_CA_CERTS={extra} in {CONFIG_FILE} has no effect: Docker Compose passes it to no OneUptime container, and {extra} is a path on this server, which they do not have."),
            format!("Rename NODE_EXTRA_CA_CERTS to TRUSTED_CA_CERTIFICATES_FILE in {CONFIG_FILE}, then run npm start: Docker Compose mounts the file in each OneUptime container and points NODE_EXTRA_CA_CERTS at it. See {TRUSTED_CA_DOCS_URL}"),
        ));
    }
    findings
}

// ============================================================================
// OwnCertificate.js + HostCertificate.js
// ============================================================================

fn own_cert_fix_of(id: &str) -> String {
    let files = "the files SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE name";
    match id {
        "own-certificate-file-missing"
        | "own-certificate-not-a-file"
        | "own-certificate-file-too-large" => format!(
            "Put HOST's certificate, followed by its chain, and its private key in {files}, each in PEM form."
        ),
        "own-certificate-no-certificate" | "own-certificate-unreadable" => format!(
            "Put HOST's certificate in PEM form, followed by its chain, in {files}. One in DER form converts with openssl x509 -inform der -in cert.der -out cert.pem; a .pfx file with openssl pkcs12 -in cert.pfx -nokeys -out cert.pem."
        ),
        "own-certificate-no-key" | "own-certificate-key-unreadable" => format!(
            "Put the certificate's private key in PEM form in {files}. A .pfx file gives it with openssl pkcs12 -in cert.pfx -nocerts -nodes -out key.pem."
        ),
        "own-certificate-key-passphrase" => format!(
            "Write the key without its passphrase, with openssl pkey -in key.pem -out key-without-passphrase.pem, and put that in {files}."
        ),
        "own-certificate-key-mismatch" => format!(
            "Put the key the certificate was issued with in {files}: for a pair, openssl x509 -noout -pubkey -in cert.pem and openssl pkey -pubout -in key.pem print the same public key."
        ),
        "own-certificate-not-first" => format!(
            "Put HOST's certificate first in {files}, then the certificates of the authorities that issued it."
        ),
        "own-certificate-wrong-name" => format!(
            "Put a certificate whose names cover HOST in {files}, or set HOST to one of its names. A wildcard covers one level: *.example.com covers oneuptime.example.com."
        ),
        "own-certificate-expired"
        | "own-certificate-not-yet-valid"
        | "own-certificate-expiring" => format!(
            "Put the renewed certificate and its key in {files}: the ingress serves them within a minute or two, with no restart."
        ),
        _ => String::new(),
    }
}

fn read_signing_key(text: &str) -> Result<Arc<dyn SigningKey>, &'static str> {
    if ENCRYPTED_KEY_MARKERS.iter().any(|m| text.contains(m)) {
        return Err("passphrase");
    }
    if !has_private_key_marker(text) {
        return Err("no-key");
    }
    let der = PrivateKeyDer::from_pem_slice(text.as_bytes()).map_err(|_| "unreadable")?;
    rustls::crypto::aws_lc_rs::sign::any_supported_type(&der).map_err(|_| "unreadable")
}

fn cert_matches_key(cert: &ParsedCert, key: &Arc<dyn SigningKey>) -> bool {
    CertifiedKey::new(
        vec![CertificateDer::from(cert.der.clone())],
        Arc::clone(key),
    )
    .keys_match()
    .is_ok()
}

fn hostname_for_cert(host: &str) -> String {
    let value = host.trim().to_ascii_lowercase();
    if value.starts_with('[') {
        return match value.find(']') {
            Some(end) => value[..=end].to_string(),
            None => value,
        };
    }
    if value.split(':').count() > 2 {
        return value;
    }
    match value.rfind(':') {
        Some(colon) => value[..colon].to_string(),
        None => value,
    }
}

/// Validates `SSL_CERTIFICATE_FILE` and `SSL_CERTIFICATE_KEY_FILE` (`OwnCertificate.js`).
pub fn own_certificate_findings(
    settings: &Settings,
    cwd: &Path,
    now: DateTime<Utc>,
) -> Vec<Finding> {
    let cert_val = settings.trimmed("SSL_CERTIFICATE_FILE");
    let key_val = settings.trimmed("SSL_CERTIFICATE_KEY_FILE");
    if cert_val.is_empty() && key_val.is_empty() {
        return Vec::new();
    }
    let mut findings = Vec::new();
    let then = " Then run npm start.";
    if settings.trimmed("PROVISION_SSL") == "true" {
        findings.push(Finding::fix(
            "own-certificate-with-provision-ssl",
            format!("SSL_CERTIFICATE_FILE serves HOST with your own certificate, and PROVISION_SSL=true would have OneUptime order another for it from Let's Encrypt: {CONFIG_FILE} sets both."),
            format!("Set PROVISION_SSL=false in {CONFIG_FILE} to serve your own, or empty SSL_CERTIFICATE_FILE and SSL_CERTIFICATE_KEY_FILE to have Let's Encrypt's. Free certificates for custom domains need neither: CUSTOM_DOMAIN_CERTIFICATES=letsencrypt turns them on.{then} See {OWN_CERT_DOCS_URL}"),
        ));
    }
    if cert_val.is_empty() || key_val.is_empty() {
        let (set_name, unset_name) = if !cert_val.is_empty() {
            ("SSL_CERTIFICATE_FILE", "SSL_CERTIFICATE_KEY_FILE")
        } else {
            ("SSL_CERTIFICATE_KEY_FILE", "SSL_CERTIFICATE_FILE")
        };
        findings.push(Finding::fix(
            "own-certificate-incomplete",
            format!("{set_name} is set in {CONFIG_FILE} and {unset_name} is not: the ingress needs both the certificate and its private key."),
            format!("Set both, each to a file in the certs folder (SSL_CERTIFICATE_FILE=./certs/oneuptime.crt, SSL_CERTIFICATE_KEY_FILE=./certs/oneuptime.key), or empty both.{then} See {OWN_CERT_DOCS_URL}"),
        ));
        return findings;
    }
    let hostname = hostname_for_cert(&settings.trimmed("HOST"));
    if hostname.is_empty() {
        findings.push(Finding::fix(
            "own-certificate-no-host",
            format!("SSL_CERTIFICATE_FILE is set, but HOST in {CONFIG_FILE} is empty, so there is no name to serve your own certificate for."),
            format!("Set HOST to the name people open OneUptime at, which the certificate covers.{then}"),
        ));
        return findings;
    }

    let certs_folder = normalize_path(&cwd.join("certs"));
    let real_certs_folder =
        fs::canonicalize(&certs_folder).unwrap_or_else(|_| certs_folder.clone());
    let mut texts: Vec<String> = Vec::new();
    let mut key_mode: Option<u32> = None;

    for (setting, value) in [
        ("SSL_CERTIFICATE_FILE", cert_val.as_str()),
        ("SSL_CERTIFICATE_KEY_FILE", key_val.as_str()),
    ] {
        let file = expand_path(value, cwd);
        let is_relative =
            !Path::new(value).is_absolute() && value != "~" && !value.starts_with("~/");
        if !is_relative || !is_inside_folder(&certs_folder, &file) {
            let real_file = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
            let in_folder = is_inside_folder(&certs_folder, &file)
                || is_inside_folder(&real_certs_folder, &real_file);
            if in_folder {
                let rel = file
                    .strip_prefix(&certs_folder)
                    .or_else(|_| real_file.strip_prefix(&real_certs_folder))
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| {
                        file.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    });
                findings.push(Finding::fix(
                    "own-certificate-outside-certs-folder",
                    format!("{setting}={value} in {CONFIG_FILE} names its file by a path that starts with /, which the ingress, where the certs folder has a path of its own, does not have."),
                    format!("Set {setting}=./certs/{rel} in {CONFIG_FILE}.{then} See {OWN_CERT_DOCS_URL}"),
                ));
            } else {
                let base = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                findings.push(Finding::fix(
                    "own-certificate-outside-certs-folder",
                    format!("{setting}={value} in {CONFIG_FILE} names a file outside the certs folder, {}, the only folder Docker Compose mounts in the ingress.", certs_folder.display()),
                    format!("Copy it into the certs folder (cp {} {}/), and set {setting}=./certs/{base} in {CONFIG_FILE}.{then} See {OWN_CERT_DOCS_URL}", file.display(), certs_folder.display()),
                ));
            }
            continue;
        }
        if file.exists() {
            let real_file = fs::canonicalize(&file).unwrap_or_else(|_| file.clone());
            if !is_inside_folder(&real_certs_folder, &real_file) {
                findings.push(Finding::fix(
                    "own-certificate-outside-certs-folder",
                    format!("{setting}={value} in {CONFIG_FILE} is a link to {}, outside the certs folder, which the ingress does not see.", real_file.display()),
                    format!("Copy the file itself into the certs folder in place of the link (cp --remove-destination {} {}). When it is renewed, copy it again.{then} See {OWN_CERT_DOCS_URL}", real_file.display(), file.display()),
                ));
                continue;
            }
        }
        let named = format!("{setting} names {value}");
        let meta = match fs::metadata(&file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let id = "own-certificate-file-missing";
                findings.push(Finding::fix(
                    id,
                    format!("{named}, which does not exist."),
                    format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
                ));
                continue;
            }
            Err(error) => {
                findings.push(Finding::warn(
                    "own-certificate-file-unreadable",
                    format!("{named}, which cannot be read ({error}). This user cannot check it, so npm start did not."),
                    format!("Run npm start as the user that owns {}, or check it with sudo npm run doctor.", file.display()),
                ));
                continue;
            }
        };
        if !meta.is_file() {
            let id = "own-certificate-not-a-file";
            findings.push(Finding::fix(
                id,
                format!("{named}, which is not a file."),
                format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
            ));
            continue;
        }
        if meta.len() > OWN_CERT_MAX_BYTES {
            let id = "own-certificate-file-too-large";
            findings.push(Finding::fix(
                id,
                format!("{named}, which is larger than 1 MB: no certificate or key is."),
                format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
            ));
            continue;
        }
        match fs::read_to_string(&file) {
            Ok(text) => {
                texts.push(text);
                if setting == "SSL_CERTIFICATE_KEY_FILE" {
                    key_mode = Some(meta.permissions().mode());
                }
            }
            Err(error) => {
                findings.push(Finding::warn(
                    "own-certificate-file-unreadable",
                    format!("{named}, which cannot be read ({error}). This user cannot check it, so npm start did not."),
                    format!("Run npm start as the user that owns {}, or check it with sudo npm run doctor.", file.display()),
                ));
            }
        }
    }

    if texts.len() == 2 {
        let cert_pem = &texts[0];
        let key_pem = &texts[1];
        let blocks = certificate_blocks(cert_pem);
        let parsed: Vec<Option<ParsedCert>> = blocks.iter().map(|b| parse_cert_body(b)).collect();
        let unreadable = parsed.iter().filter(|c| c.is_none()).count();
        let certs: Vec<ParsedCert> = parsed.into_iter().flatten().collect();
        let first_cert = certs.first().filter(|_| unreadable == 0);
        let mut pair_findings: Vec<Finding> = Vec::new();
        let push_stop = |list: &mut Vec<Finding>, id: &str, msg: String| {
            list.push(Finding::fix(
                id,
                msg,
                format!("{}{then} See {OWN_CERT_DOCS_URL}", own_cert_fix_of(id)),
            ));
        };

        if blocks.is_empty() {
            push_stop(
                &mut pair_findings,
                "own-certificate-no-certificate",
                format!("{cert_val} (SSL_CERTIFICATE_FILE) holds no certificate in PEM form (-----BEGIN CERTIFICATE-----)."),
            );
        } else if unreadable > 0 {
            let block_word = if unreadable == 1 { "block" } else { "blocks" };
            push_stop(
                &mut pair_findings,
                "own-certificate-unreadable",
                format!("{cert_val} (SSL_CERTIFICATE_FILE) holds {unreadable} {block_word} marked as a certificate that cannot be read as one."),
            );
        }

        if let Some(cert) = first_cert {
            if cert.valid_to <= now {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-expired",
                    format!(
                        "The certificate in {cert_val} expired on {}, so browsers refuse it.",
                        day_of(cert.valid_to)
                    ),
                );
            } else if cert.valid_from > now {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-not-yet-valid",
                    format!("The certificate in {cert_val} is valid only from {}, so browsers refuse it until then.", day_of(cert.valid_from)),
                );
            }
            if !cert.covers(&hostname) {
                let names = cert.names();
                let listed_names = if names.is_empty() {
                    "no name".to_string()
                } else {
                    names.join(", ")
                };
                push_stop(
                    &mut pair_findings,
                    "own-certificate-wrong-name",
                    format!("The certificate in {cert_val} is for {listed_names}, which does not cover {hostname}, HOST's name, so browsers refuse it."),
                );
            }
        }

        let key = match read_signing_key(key_pem) {
            Ok(key) => Some(key),
            Err("passphrase") => {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-key-passphrase",
                    format!("The private key in {key_val} (SSL_CERTIFICATE_KEY_FILE) needs a passphrase, which nginx cannot type."),
                );
                None
            }
            Err("no-key") => {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-no-key",
                    format!("{key_val} (SSL_CERTIFICATE_KEY_FILE) holds no private key in PEM form (-----BEGIN PRIVATE KEY-----)."),
                );
                None
            }
            Err(_) => {
                push_stop(
                    &mut pair_findings,
                    "own-certificate-key-unreadable",
                    format!(
                        "{key_val} (SSL_CERTIFICATE_KEY_FILE) cannot be read as a private key."
                    ),
                );
                None
            }
        };

        if let (Some(cert), Some(key)) = (first_cert, &key) {
            if !cert_matches_key(cert, key) {
                if certs[1..].iter().any(|later| cert_matches_key(later, key)) {
                    push_stop(
                        &mut pair_findings,
                        "own-certificate-not-first",
                        format!("The private key in {key_val} belongs to a certificate after the first one in {cert_val}, and nginx serves the first: HOST's certificate has to come first, then its chain."),
                    );
                } else {
                    push_stop(
                        &mut pair_findings,
                        "own-certificate-key-mismatch",
                        format!("The private key in {key_val} is not the key of the certificate in {cert_val}, so nginx cannot serve them."),
                    );
                }
            }
        }

        if let Some(cert) =
            first_cert.filter(|_| !pair_findings.iter().any(|f| f.level == Level::Fix))
        {
            let days = (cert.valid_to - now)
                .num_milliseconds()
                .div_euclid(MILLIS_PER_DAY);
            if days <= OWN_CERT_EXPIRY_WARN_DAYS {
                let d = days.max(0);
                let day_word = if d == 1 { "day" } else { "days" };
                let id = "own-certificate-expiring";
                pair_findings.push(Finding::warn(
                    id,
                    format!(
                        "The certificate in {cert_val} expires on {}, in {d} {day_word}.",
                        day_of(cert.valid_to)
                    ),
                    own_cert_fix_of(id),
                ));
            }
            let names = cert.names();
            let listed_names = if names.is_empty() {
                "no name".to_string()
            } else {
                names.join(", ")
            };
            pair_findings.push(Finding::ok(
                "own-certificate-valid",
                format!(
                    "HOST ({hostname}) is served with the certificate in {cert_val}, issued by {} for {listed_names}; it expires on {}.",
                    cert.issuer(),
                    day_of(cert.valid_to),
                ),
            ));
        }
        findings.extend(pair_findings);
    }

    if key_mode.is_some_and(|mode| (mode & 0o004) != 0) {
        findings.push(Finding::warn(
            "own-certificate-key-permissions",
            format!("Every user of this server can read the private key in {key_val}."),
            format!(
                "Keep it to its owner: chmod 600 {}. The ingress reads it as root.",
                expand_path(&key_val, cwd).display()
            ),
        ));
    }

    let protocol = settings.trimmed("HTTP_PROTOCOL").to_ascii_lowercase();
    if protocol != "https" {
        let shown = if protocol.is_empty() {
            "empty"
        } else {
            protocol.as_str()
        };
        findings.push(Finding::warn(
            "own-certificate-http-protocol",
            format!("SSL_CERTIFICATE_FILE serves HOST over HTTPS, but HTTP_PROTOCOL in {CONFIG_FILE} is {shown}: OneUptime builds http:// links, and keeps sign-in cookies off HTTPS."),
            format!("Set HTTP_PROTOCOL=https in {CONFIG_FILE}.{then}"),
        ));
    }
    findings
}

// ============================================================================
// ConfigSettings.js & SettingValues.js
// ============================================================================

const ONE_RUN_SETTINGS: [(&str, &str); 7] = [
    ("ONEUPTIME_ALLOW_MAJOR_SKIP", "npm run update"),
    ("ONEUPTIME_RUN_BACKUP", "npm run update"),
    ("ONEUPTIME_SETUP_WAIT_SECONDS", "npm run finish-setup"),
    ("ONEUPTIME_SKIP_BACKUP", "npm run update"),
    ("ONEUPTIME_UPGRADE_ACCEPT_FINDINGS", "npm run upgrade"),
    ("ONEUPTIME_UPDATE_TO", "npm run update"),
    ("ONEUPTIME_UPDATE_BUNDLE", "npm run update"),
];

const RENAMED_OLD_NAMES: [&str; 9] = [
    "REDIS_HOST",
    "REDIS_PORT",
    "REDIS_DB",
    "REDIS_USERNAME",
    "REDIS_PASSWORD",
    "REDIS_TLS_CA",
    "REDIS_TLS_CERT",
    "REDIS_TLS_KEY",
    "REDIS_TLS_SENTINEL_MODE",
];

const NAME_HINTS: [(&str, &str); 9] = [
    ("PORT", "ONEUPTIME_HTTP_PORT"),
    ("HTTP_PORT", "ONEUPTIME_HTTP_PORT"),
    ("ONEUPTIME_PORT", "ONEUPTIME_HTTP_PORT"),
    ("DOMAIN", "HOST"),
    ("HOSTNAME", "HOST"),
    ("HOST_NAME", "HOST"),
    ("ONEUPTIME_HOST", "HOST"),
    ("SSL", "PROVISION_SSL"),
    ("HTTPS", "PROVISION_SSL"),
];

const NOT_AN_INSTALLS_COMPOSE_FILES: [&str; 1] = ["docker-compose.rust.yml"];

fn is_ident_start(b: u8) -> bool {
    b.is_ascii_alphabetic() || b == b'_'
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn settings_compose_reads(compose_text: &str) -> HashSet<String> {
    let mut names = HashSet::new();
    let lines: Vec<&str> = compose_text.split('\n').collect();
    if let Some(start) = lines
        .iter()
        .position(|l| l.starts_with("x-settings-by-name:"))
    {
        for line in &lines[start + 1..] {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") {
                continue;
            }
            let Some(rest) = line.strip_prefix("  ") else {
                break;
            };
            let Some(name) = rest.trim_end().strip_suffix(':') else {
                break;
            };
            if !name.is_empty()
                && name.as_bytes().first().is_some_and(|&b| is_ident_start(b))
                && name.bytes().all(is_ident_byte)
            {
                names.insert(name.to_string());
            } else {
                break;
            }
        }
    }
    let bytes = compose_text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'$' && bytes[i + 1] == b'{' && (i == 0 || bytes[i - 1] != b'$') {
            let start = i + 2;
            if start < bytes.len() && is_ident_start(bytes[start]) {
                let mut end = start + 1;
                while end < bytes.len() && is_ident_byte(bytes[end]) {
                    end += 1;
                }
                names.insert(compose_text[start..end].to_string());
                i = end;
                continue;
            }
        }
        i += 1;
    }
    names
}

fn is_compose_yaml_name(name: &str) -> bool {
    let rest = name.strip_prefix("docker-").unwrap_or(name);
    let Some(middle) = rest.strip_prefix("compose") else {
        return false;
    };
    let Some(stem) = middle
        .strip_suffix(".yml")
        .or_else(|| middle.strip_suffix(".yaml"))
    else {
        return false;
    };
    stem.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Computes the set of setting names read by OneUptime in `cwd` (`ConfigSettings.js::knownSettingNames`).
/// Returns `None` if `config.example.env` or `docker-compose.base.yml` is absent.
pub fn known_setting_names(cwd: &Path, settings: &Settings) -> Option<HashSet<String>> {
    let template = fs::read_to_string(cwd.join("config.example.env")).ok()?;
    let base = fs::read_to_string(cwd.join("docker-compose.base.yml")).ok()?;
    let mut known: HashSet<String> = HashSet::new();

    for line in template.split('\n') {
        if let Some((key, _)) = line.split_once('=') {
            if !key.is_empty()
                && key.as_bytes().first().is_some_and(|&b| is_ident_start(b))
                && key.bytes().all(is_ident_byte)
            {
                known.insert(key.to_string());
            }
        }
    }
    known.extend(settings_compose_reads(&base));

    let mut compose_files: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(cwd) {
        let mut names: Vec<String> = entries
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .collect();
        names.sort();
        for name in names {
            if is_compose_yaml_name(&name)
                && !NOT_AN_INSTALLS_COMPOSE_FILES.contains(&name.as_str())
            {
                compose_files.push(cwd.join(name));
            }
        }
    }
    let cf = settings.trimmed("COMPOSE_FILE");
    if !cf.is_empty() {
        let sep = {
            let s = settings.trimmed("COMPOSE_PATH_SEPARATOR");
            if s.is_empty() {
                ":".to_string()
            } else {
                s
            }
        };
        for entry in cf.split(&sep) {
            let trimmed = entry.trim();
            if !trimmed.is_empty() {
                let path = cwd.join(trimmed);
                if !compose_files.contains(&path) {
                    compose_files.push(path);
                }
            }
        }
    }
    for file in compose_files {
        if let Ok(text) = fs::read_to_string(&file) {
            known.extend(settings_compose_reads(&text));
        }
    }
    for old in RENAMED_OLD_NAMES {
        known.insert(old.to_string());
    }
    for def in settings_list() {
        if def.owner == SettingOwner::OneUptime {
            known.insert(def.name.clone());
        }
    }
    Some(known)
}

fn damerau_levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    let mut rows = vec![vec![0usize; b.len() + 1]; a.len() + 1];
    for (i, row) in rows.iter_mut().enumerate() {
        row[0] = i;
    }
    for (j, cell) in rows[0].iter_mut().enumerate() {
        *cell = j;
    }
    for i in 1..=a.len() {
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (rows[i - 1][j] + 1)
                .min(rows[i][j - 1] + 1)
                .min(rows[i - 1][j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(rows[i - 2][j - 2] + 1);
            }
            rows[i][j] = best;
        }
    }
    rows[a.len()][b.len()]
}

/// Suggests the closest known setting name (`ConfigSettings.js::closestName`).
pub fn closest_name(name: &str, known: &HashSet<String>) -> Option<String> {
    let upper = name.to_ascii_uppercase();
    if upper != name && known.contains(&upper) {
        return Some(upper);
    }
    if let Some((_, hint)) = NAME_HINTS.iter().find(|(k, _)| *k == upper) {
        if known.contains(*hint) {
            return Some((*hint).to_string());
        }
    }
    let allowed = if upper.len() < 8 { 1 } else { 2 };
    let mut sorted: Vec<&String> = known.iter().collect();
    sorted.sort();
    let mut best: Option<String> = None;
    let mut best_distance = allowed + 1;
    for candidate in sorted {
        if candidate.len().abs_diff(upper.len()) > allowed {
            continue;
        }
        let dist = damerau_levenshtein(&upper, candidate);
        if dist < best_distance {
            best = Some(candidate.clone());
            best_distance = dist;
        }
    }
    best
}

fn shell_value_of(value: &str) -> String {
    if !value.is_empty()
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./:@%+,=-".contains(&b))
    {
        value.to_string()
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}

fn not_passed_kind(name: &str) -> Option<&'static str> {
    if let Some(def) = setting_definition(name) {
        return match def.owner {
            SettingOwner::Platform => Some("platform"),
            SettingOwner::Internal => Some("internal"),
            SettingOwner::OneUptime => None,
        };
    }
    if name.starts_with("OTEL_") || name.starts_with("AWS_") {
        return Some("platform");
    }
    if name.starts_with("ENTERPRISE_MARKETPLACE") {
        return Some("internal");
    }
    if name.starts_with("PROBE_") {
        return Some("probe");
    }
    if name.starts_with("ONEUPTIME_RUNNER_") {
        return Some("runner");
    }
    None
}

/// Checks for one-run-only, no-longer-read, not-passed, and unknown setting names (`ConfigSettings.js`).
pub fn setting_name_findings(settings: &Settings, known: Option<&HashSet<String>>) -> Vec<Finding> {
    let Some(known) = known else {
        return Vec::new();
    };
    let mut findings = Vec::new();
    for name in settings.keys() {
        if let Some((_, command)) = ONE_RUN_SETTINGS.iter().find(|(k, _)| *k == name) {
            let value = settings.trimmed(name);
            if !value.is_empty() {
                let sv = shell_value_of(&value);
                let mut finding = Finding::warn(
                    "setting-for-one-run",
                    format!("{name} in {CONFIG_FILE} does nothing: {command} reads it only from the shell it runs in, for that one run, as in {name}={sv} {command}."),
                    format!("Delete {name} from {CONFIG_FILE}, and give it to the run that needs it: {name}={sv} {command}."),
                );
                finding.component = Some(name.clone());
                findings.push(finding);
            }
            continue;
        }
        if let Some(not_read) = setting_not_read(name) {
            if not_read.is_set_by(&settings.trimmed(name)) {
                let last = not_read
                    .last_shipped_in
                    .map(|v| format!(" {v} was the last release with it."))
                    .unwrap_or_default();
                let mut finding = Finding::warn(
                    "setting-no-longer-read",
                    format!(
                        "{name} in {CONFIG_FILE} does nothing: {}{last}",
                        not_read.why
                    ),
                    format!("Delete {name} from {CONFIG_FILE}."),
                );
                finding.component = Some(name.clone());
                findings.push(finding);
            }
            continue;
        }
        if known.contains(name) || name.starts_with("COMPOSE_") || name.starts_with("DOCKER_") {
            continue;
        }
        let closest = closest_name(name, known);
        if let Some(kind) = not_passed_kind(name).filter(|_| closest.is_none()) {
            let (msg, fix) = match kind {
                "platform" => (
                    format!("{name} in {CONFIG_FILE} does not reach OneUptime: Docker Compose passes OneUptime's containers only OneUptime's own settings, and {name} is set by the system they run on."),
                    format!("Delete {name} from {CONFIG_FILE}. To set it in a container anyway, add it to that service's environment in a docker-compose.override.yml."),
                ),
                "internal" => (
                    format!("{name} in {CONFIG_FILE} does nothing: OneUptime's compose files set {name} for each container themselves."),
                    format!("Delete {name} from {CONFIG_FILE}."),
                ),
                "probe" => (
                    format!("{name} in {CONFIG_FILE} does not reach the probes Docker Compose runs: they take the GLOBAL_PROBE_1_... and GLOBAL_PROBE_2_... settings in {CONFIG_FILE}."),
                    format!("To set {name} for a probe, add it to that probe's environment (probe-1 or probe-2) in a docker-compose.override.yml, and delete it from {CONFIG_FILE}."),
                ),
                "runner" => (
                    format!("{name} in {CONFIG_FILE} does not reach the runner Docker Compose runs: it takes the GLOBAL_RUNNER_... settings in {CONFIG_FILE}."),
                    format!("To set {name} for the runner, add it to the global-runner service's environment in a docker-compose.override.yml, and delete it from {CONFIG_FILE}."),
                ),
                _ => continue,
            };
            let mut finding = Finding::warn("setting-not-passed", msg, fix);
            finding.component = Some(name.clone());
            findings.push(finding);
            continue;
        }
        let (msg, fix) = match closest {
            Some(ref suggestion) => (
                format!("{name} in {CONFIG_FILE} is not a setting OneUptime reads, so it does nothing. Did you mean {suggestion}?"),
                format!("Rename {name} to {suggestion} in {CONFIG_FILE}, then run npm start."),
            ),
            None => (
                format!("{name} in {CONFIG_FILE} is not a setting OneUptime reads, so it does nothing."),
                format!("Check the name against {SETTINGS_REFERENCE_URL}, which lists every setting, or delete the line."),
            ),
        };
        let mut finding = Finding::warn("setting-unknown", msg, fix);
        finding.component = Some(name.clone());
        findings.push(finding);
    }
    findings
}

/// Validates every setting value in `settings` against `ou_config`'s setting registry (`SettingValues.js`).
pub fn setting_value_findings(
    settings: &Settings,
    where_text: &str,
    apply_text: &str,
) -> Vec<Finding> {
    let mut findings = Vec::new();
    for (name, raw) in settings.pairs() {
        let Some(def) = setting_definition(&name) else {
            continue;
        };
        if setting_not_read(&name).is_some() {
            continue;
        }
        let read = read_setting_value(def, Some(&raw));
        let shown = if def.is_secret {
            name.clone()
        } else {
            format!("{name}={}", raw.trim())
        };
        match read.state {
            SettingValueState::Invalid => {
                let fallback = match def.default_value.as_deref().filter(|s| !s.is_empty()) {
                    Some(_) if def.is_secret => "its default",
                    Some(default) => default,
                    None => "nothing",
                };
                let reason = read.reason.as_deref().unwrap_or("invalid value");
                let expected = read.expected.unwrap_or_default();
                let is_word = matches!(def.kind, SettingType::Boolean | SettingType::Enum);
                let fix = if is_word {
                    let choices: Vec<String> =
                        expected.iter().map(|v| format!("{name}={v}")).collect();
                    format!(
                        "Write {} {where_text}, {apply_text}.",
                        listed_values(&choices)
                    )
                } else {
                    format!(
                        "Set {name} {where_text} to {}, {apply_text}.",
                        expected.first().map_or("a valid value", String::as_str),
                    )
                };
                let mut finding = Finding::warn(
                    "invalid-environment-config",
                    format!("{shown} {where_text} is not a value OneUptime reads ({reason}), so it uses {fallback} instead."),
                    fix,
                );
                finding.component = Some(name);
                findings.push(finding);
            }
            SettingValueState::Respelled if !def.is_secret => {
                let canonical = read.value.unwrap_or_default();
                let mut finding = Finding::new(
                    "setting-value-respelled",
                    Level::Note,
                    format!("{shown} {where_text} works, as {canonical}."),
                    Some(format!(
                        "Write it {name}={canonical}, as OneUptime spells it."
                    )),
                );
                finding.component = Some(name);
                findings.push(finding);
            }
            _ => {}
        }
    }
    findings
}

fn bytes_in_words(bytes: u64) -> String {
    let units: [(u64, &str); 3] = [
        (1_000_000_000_000, "TB"),
        (1_000_000_000, "GB"),
        (1_000_000, "MB"),
    ];
    for (size, unit) in units {
        if bytes >= size {
            let rounded = ((bytes as f64 / size as f64) * 10.0).round() / 10.0;
            return format!("{rounded} {unit}");
        }
    }
    format!("{bytes} bytes")
}

/// Checks agreement between configured budgets and server disk (`SettingValues.js::settingAgreementFindings`).
pub fn setting_agreement_findings(settings: &Settings, disk: Option<&DiskInfo>) -> Vec<Finding> {
    let Some(disk) = disk.filter(|d| d.free_bytes > 0) else {
        return Vec::new();
    };
    let running_value = |name: &str| -> Option<String> {
        let def = setting_definition(name)?;
        let read = read_setting_value(def, settings.get(name));
        match read.state {
            SettingValueState::Valid | SettingValueState::Respelled => read.value,
            _ => def.default_value.clone(),
        }
    };
    let is_recording = running_value("SESSION_REPLAY_INGEST_ENABLED").as_deref() != Some("false");
    let budget = running_value("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY")
        .and_then(|v| v.parse::<u64>().ok());
    if let Some(budget) = budget.filter(|&b| is_recording && b >= disk.free_bytes) {
        let mount = if disk.mount_point.is_empty() {
            String::new()
        } else {
            format!(" ({})", disk.mount_point)
        };
        let mut finding = Finding::warn(
            "session-replay-budget-exceeds-disk",
            format!(
                "SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY lets one project's session recordings take {} a day, and the disk ClickHouse keeps them on{mount} has {} free: one day of them could fill it, and stop the databases on it.",
                bytes_in_words(budget),
                bytes_in_words(disk.free_bytes),
            ),
            format!("Set SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY in {CONFIG_FILE} to a small part of the disk's free space, in bytes, then run npm start."),
        );
        finding.component = Some("SESSION_REPLAY_MAX_BYTES_PER_PROJECT_PER_DAY".to_string());
        return vec![finding];
    }
    Vec::new()
}

// ============================================================================
// Preflight.js::dnsFindings
// ============================================================================

/// Outcome of a DNS lookup for `HOST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DnsLookup {
    /// Hostname resolved.
    Found,
    /// Hostname definitely did not resolve (`NXDOMAIN` / not found).
    NotFound,
    /// Lookup timed out or could not determine.
    Unknown,
}

/// Performs a bounded (3s) system DNS lookup for `hostname` (`Preflight.js::defaultLookup`).
pub fn default_lookup_host(hostname: &str) -> DnsLookup {
    let target = format!("{hostname}:80");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let outcome = match target.to_socket_addrs() {
            Ok(mut iter) => {
                if iter.next().is_some() {
                    DnsLookup::Found
                } else {
                    DnsLookup::NotFound
                }
            }
            Err(error) => {
                let text = error.to_string().to_ascii_lowercase();
                if text.contains("name or service not known")
                    || text.contains("nodename nor servname")
                    || text.contains("no address associated")
                    || text.contains("non-recoverable failure")
                    || text.contains("does not exist")
                {
                    DnsLookup::NotFound
                } else {
                    DnsLookup::Unknown
                }
            }
        };
        let _ = tx.send(outcome);
    });
    rx.recv_timeout(Duration::from_secs(3))
        .unwrap_or(DnsLookup::Unknown)
}

/// Checks whether a domain-name `HOST` resolves in DNS (`Preflight.js::dnsFindings`).
pub fn dns_findings(settings: &Settings, lookup: &dyn Fn(&str) -> DnsLookup) -> Vec<Finding> {
    let host = settings.trimmed("HOST");
    if host.is_empty() {
        return Vec::new();
    }
    // If host_findings already reports a stop/fix problem for HOST's shape, skip DNS.
    if host_findings(settings)
        .iter()
        .any(|f| f.level == Level::Fix)
    {
        return Vec::new();
    }
    let (hostname, _) = split_host(&host);
    if LOOPBACK_HOSTS.contains(&hostname.to_ascii_lowercase().as_str())
        || is_ip_address(&hostname)
        || EVERY_ADDRESS.contains(&hostname.as_str())
        || !hostname.contains('.')
    {
        return Vec::new();
    }
    if lookup(&hostname) != DnsLookup::NotFound {
        return Vec::new();
    }
    let ssl_clause = if settings.trimmed("PROVISION_SSL") == "true" {
        ", and Let's Encrypt cannot issue its certificate"
    } else {
        ""
    };
    vec![Finding::new(
        "host-dns-not-found",
        Level::Warn,
        format!(
            "HOST is {host}, and {hostname} does not resolve yet. People cannot open OneUptime by that name until a DNS record points it at this server{ssl_clause}."
        ),
        None,
    )]
}

/// Deduplicated sorted list of non-loopback IPv4 addresses on this host (for wizard default suggestion).
pub fn detected_local_ipv4() -> Option<String> {
    let mut found: BTreeSet<String> = BTreeSet::new();
    if let Ok(socket) = std::net::UdpSocket::bind("0.0.0.0:0") {
        if socket.connect("1.1.1.1:80").is_ok() {
            if let Ok(addr) = socket.local_addr() {
                if let IpAddr::V4(ip) = addr.ip() {
                    if !ip.is_loopback() && !ip.is_unspecified() {
                        found.insert(ip.to_string());
                    }
                }
            }
        }
    }
    found.into_iter().next()
}

/// Formats a finding as `Preflight.js` prints it: message followed by fix if present.
pub fn preflight_message_of(finding: &Finding) -> String {
    match finding.fix.as_deref().filter(|s| !s.is_empty()) {
        Some(fix) => format!("{} {fix}", finding.message),
        None => finding.message.clone(),
    }
}

/// Reference link for Docker Compose guide (re-exported for convenience).
pub const PREFLIGHT_DOCS_URL: &str = DOCS_URL;
