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

mod certificates;
mod settings_and_dns;

pub use certificates::*;
pub use settings_and_dns::*;
