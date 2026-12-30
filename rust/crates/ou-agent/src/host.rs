//! Native Linux host collector replacing Go `agents/InfrastructureAgent`.
//!
//! Wire-compatible with OneUptime's `/server-monitor/secret-key/verify/<key>`
//! and `/server-monitor/response/ingest/<key>` endpoints:
//! - Exact `ServerMonitorReport` JSON schema wrapped in `{"serverMonitorResponse": ...}`
//! - Gzipped POST every 30s with startup jitter `[0, 10s)` and exponential backoff
//! - Key verification retries 408/429/5xx/network doubling `5s -> 1m`, exits on 4xx or refused redirect
//! - Watched processes sync (max 50/kind, max 4096 B/value, trimmed & lowercased)
//! - Native Linux `/proc` & `/sys` readers (zero `unsafe`)

use crate::config::{ConfigError, HostConfigFile};
use crate::framework::{
    build_http_client, is_redirect_refused_error, parse_retry_after, AgentError, AgentResult,
    Collector, CollectorContext, MAX_RETRY_AFTER_SECS, MIN_RETRY_AFTER_SECS,
};
use crate::otlp::gzip_bytes;
use crate::redact::{mask_secret, redact_secret, REDACTED_PLACEHOLDER};
use crate::trust::told_of_oneuptime;
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use parking_lot::Mutex;
use rand::Rng;
use regex_automata::meta::Regex;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tracing::{error, info, warn};

mod collector;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    test
))]
mod mac_bsd;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    test
))]
mod mac_bsd_parsers;
mod platform_parsers;
#[cfg(any(
    target_os = "macos",
    target_os = "freebsd",
    target_os = "openbsd",
    target_os = "windows",
    test
))]
mod shared;
#[cfg(target_os = "windows")]
mod windows_answers;
#[cfg(any(target_os = "windows", test))]
mod windows_host;

pub use collector::*;
#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
use mac_bsd::THIS_HOST;
pub use platform_parsers::*;
#[cfg(target_os = "windows")]
use windows_answers::THIS_HOST;

/// Header carrying the agent build version on verify & ingest requests.
pub const AGENT_VERSION_HEADER: &str = "X-OneUptime-Agent-Version";

/// Default host metrics report interval (30 seconds).
pub const DEFAULT_HOST_REPORT_INTERVAL: Duration = Duration::from_secs(30);

/// Default watched-processes refresh interval (5 minutes).
pub const DEFAULT_WATCHED_REFRESH_INTERVAL: Duration = Duration::from_secs(300);

/// Maximum command line bytes per reported process (UTF-8 boundary safe).
pub const MAX_PROCESS_CMDLINE_BYTES: usize = 512;

/// Maximum top processes reported per tick (matched watched processes are appended).
pub const MAX_REPORTED_PROCESSES: usize = 100;

/// Maximum watched filter entries per kind (`names`, `commands`, `pids`).
pub const MAX_WATCHED_VALUES_PER_KIND: usize = 50;

/// Maximum byte length of a single watched filter value.
pub const MAX_WATCHED_VALUE_BYTES: usize = 4096;

/// Loopback, container and VM interfaces: the ones OneUptime's default collector configs leave out
/// (`HOST_COLLECTOR_EXCLUDED_INTERFACES`, whose test holds the two equal).
pub const VIRTUAL_INTERFACE_PATTERN: &str = r"^(lo[0-9]*|cbr0|[0-9a-f]{15})$|^(veth|docker|br-|podman|cni|cali|tunl|vxlan|flannel|eni|azv|gke|lxc|cilium_|genev_sys|ovs-|ovn-|kube-ipvs|kube-bridge|weave|virbr|vnet|tap)";

static VIRTUAL_IFACE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(VIRTUAL_INTERFACE_PATTERN).ok());

/// Returns `true` when `name` is a loopback/container/virtual network interface
/// excluded from host network reporting.
pub fn is_virtual_interface(name: &str) -> bool {
    VIRTUAL_IFACE_RE
        .as_ref()
        .is_some_and(|re| re.is_match(name.as_bytes()))
}

/// Filesystems that are always 100% full or hold no user files (matching Go `alwaysFullFilesystems`).
pub fn is_always_full_filesystem(fstype: &str) -> bool {
    matches!(
        fstype.trim().to_ascii_lowercase().as_str(),
        "squashfs"
            | "iso9660"
            | "cd9660"
            | "cdfs"
            | "udf"
            | "devfs"
            | "fdescfs"
            | "procfs"
            | "linprocfs"
            | "autofs"
    )
}

/// Default timeout for a single mountpoint `stat -f` call so a hung mount never stalls reports.
pub const DEFAULT_STATFS_TIMEOUT: Duration = Duration::from_secs(20);

/// Default initial CPU sampling window before the first report (matches Go `cpu.go:139`).
pub const DEFAULT_INITIAL_CPU_SAMPLE_DELAY: Duration = Duration::from_secs(1);

/// Pseudo, virtual, and network filesystems excluded when `/proc/filesystems` is unavailable.
fn is_pseudo_filesystem(fstype: &str) -> bool {
    let lower = fstype.trim().to_ascii_lowercase();
    if lower.starts_with("fuse.") || lower == "fuse" {
        return true;
    }
    matches!(
        lower.as_str(),
        "proc"
            | "sysfs"
            | "tmpfs"
            | "devtmpfs"
            | "devpts"
            | "cgroup"
            | "cgroup2"
            | "overlay"
            | "nsfs"
            | "debugfs"
            | "tracefs"
            | "securityfs"
            | "pstore"
            | "mqueue"
            | "hugetlbfs"
            | "fusectl"
            | "configfs"
            | "rpc_pipefs"
            | "binfmt_misc"
            | "bpf"
            | "ramfs"
            | "efivarfs"
            | "autofs"
            | "nfs"
            | "nfs4"
            | "cifs"
            | "smb3"
            | "smbfs"
            | "sshfs"
            | "glusterfs"
            | "ceph"
            | "lustre"
            | "davfs"
            | "9p"
            | "vboxsf"
            | "virtiofs"
    )
}

/// Parses `/proc/filesystems`, returning physical (non-`nodev`) filesystems plus `"zfs"`,
/// matching Go gopsutil `disk.Partitions(false)`.
pub fn parse_proc_filesystems(content: &str) -> HashSet<String> {
    let mut allowed = HashSet::new();
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut parts = trimmed.split_whitespace();
        let Some(first) = parts.next() else {
            continue;
        };
        if first.eq_ignore_ascii_case("nodev") {
            if let Some(fs_name) = parts.next() {
                if fs_name.eq_ignore_ascii_case("zfs") {
                    allowed.insert("zfs".to_string());
                }
            }
        } else {
            allowed.insert(first.to_ascii_lowercase());
        }
    }
    allowed
}

/// Maps a Linux single-character process state from `/proc/<pid>/stat` to the
/// word reported by Go's gopsutil `Process.Status()`.
pub fn linux_process_state_word(state: char) -> String {
    match state {
        'R' => "running".to_string(),
        'S' => "sleep".to_string(),
        'D' => "wait".to_string(),
        'Z' => "zombie".to_string(),
        'T' | 't' => "stop".to_string(),
        'I' => "idle".to_string(),
        'L' => "lock".to_string(),
        'W' => "paging".to_string(),
        'X' | 'x' => "dead".to_string(),
        other => other.to_string(),
    }
}

/// Parses Linux `/proc/self/auxv` binary pairs into `(page_size, clk_tck)` without `unsafe`.
pub fn parse_linux_auxv(bytes: &[u8]) -> (Option<u64>, Option<u64>) {
    const AT_NULL: usize = 0;
    const AT_PAGESZ: usize = 6;
    const AT_CLKTCK: usize = 17;

    let word = std::mem::size_of::<usize>();
    let mut page_size = None;
    let mut clk_tck = None;
    let mut idx = 0usize;
    while idx.saturating_add(word.saturating_mul(2)) <= bytes.len() {
        let key = usize::from_ne_bytes(match bytes[idx..idx + word].try_into() {
            Ok(arr) => arr,
            Err(_) => break,
        });
        let val = usize::from_ne_bytes(match bytes[idx + word..idx + word * 2].try_into() {
            Ok(arr) => arr,
            Err(_) => break,
        });
        if key == AT_NULL {
            break;
        }
        if key == AT_PAGESZ && val > 0 {
            page_size = Some(val as u64);
        } else if key == AT_CLKTCK && val > 0 {
            clk_tck = Some(val as u64);
        }
        idx += word * 2;
    }
    (page_size, clk_tck)
}

fn detect_system_page_size_and_clk_tck(proc_root: &Path) -> (u64, u64) {
    let (mut page_size, mut clk_tck) = fs::read(proc_root.join("self/auxv"))
        .ok()
        .map(|bytes| parse_linux_auxv(&bytes))
        .unwrap_or((None, None));

    let is_real_proc = proc_root == Path::new("/proc");
    if is_real_proc {
        if page_size.is_none() {
            page_size = Command::new("getconf")
                .arg("PAGESIZE")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&v| v > 0);
        }
        if clk_tck.is_none() {
            clk_tck = Command::new("getconf")
                .arg("CLK_TCK")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse::<u64>().ok())
                .filter(|&v| v > 0);
        }
    }

    (page_size.unwrap_or(4096), clk_tck.unwrap_or(100))
}

// ============================================================================
// Wire models (100% JSON compatible with Go agents/InfrastructureAgent/model/*)
// ============================================================================

/// Aggregate and per-core CPU utilization metrics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CpuMetrics {
    /// Total CPU usage percentage (0..100).
    pub percent_used: f64,
    /// Logical CPU core count.
    pub cores: usize,
    /// Per-core usage percentages.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub per_core_percent: Vec<f64>,
    /// User time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_user_percent: f64,
    /// System time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_system_percent: f64,
    /// Idle time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_idle_percent: f64,
    /// I/O wait time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_io_wait_percent: f64,
    /// Steal time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_steal_percent: f64,
    /// Nice time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_nice_percent: f64,
    /// Hardware IRQ time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_irq_percent: f64,
    /// Software IRQ time percent.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub time_soft_irq_percent: f64,
}

/// Host RAM and swap metrics.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MemoryMetrics {
    /// Total physical memory in bytes.
    pub total: u64,
    /// Free memory in bytes.
    pub free: u64,
    /// Used memory in bytes.
    pub used: u64,
    /// Percent of memory used.
    pub percent_used: f64,
    /// Percent of memory free.
    pub percent_free: f64,
    /// Available memory in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub available: u64,
    /// Kernel buffers in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub buffers: u64,
    /// Page cache in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub cached: u64,
    /// Swap total in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub swap_total: u64,
    /// Swap used in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub swap_used: u64,
    /// Swap free in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub swap_free: u64,
    /// Swap percent used.
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub swap_percent_used: f64,
}

/// Mounted partition disk usage and I/O counters.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasicDiskMetrics {
    /// Total partition size in bytes.
    pub total: u64,
    /// Available free space in bytes.
    pub free: u64,
    /// Used space in bytes.
    pub used: u64,
    /// Mount path (e.g., `"/"`).
    pub disk_path: String,
    /// Percentage used (`used / (used + free) * 100`).
    pub percent_used: f64,
    /// Percentage free (`100 - percent_used`).
    pub percent_free: f64,
    /// Block device path.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
    /// Filesystem type.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fstype: String,
    /// Cumulative bytes read.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub read_bytes: u64,
    /// Cumulative bytes written.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub write_bytes: u64,
    /// Cumulative read operations.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub read_count: u64,
    /// Cumulative write operations.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub write_count: u64,
    /// Cumulative I/O time in milliseconds.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub io_time_ms: u64,
}

/// Per-interface network counters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkInterfaceMetrics {
    /// Interface name (e.g., `"eth0"`).
    pub interface_name: String,
    /// Bytes received.
    pub bytes_received: u64,
    /// Bytes sent.
    pub bytes_sent: u64,
    /// Packets received.
    pub packets_received: u64,
    /// Packets sent.
    pub packets_sent: u64,
    /// Receive errors.
    pub errors_in: u64,
    /// Transmit errors.
    pub errors_out: u64,
    /// Receive drops.
    pub drops_in: u64,
    /// Transmit drops.
    pub drops_out: u64,
}

/// Aggregate network metrics and O(1) socket counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NetworkMetrics {
    /// Physical non-virtual interfaces.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub interfaces: Vec<NetworkInterfaceMetrics>,
    /// Sum of `bytes_received` across reported interfaces.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub total_bytes_received: u64,
    /// Sum of `bytes_sent` across reported interfaces.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub total_bytes_sent: u64,
    /// Sum of `packets_received`.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub total_packets_received: u64,
    /// Sum of `packets_sent`.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub total_packets_sent: u64,
    /// Established TCP connections (`CurrEstab` from `/proc/net/snmp`).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub connections_established: i32,
    /// Listening connections (optional).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub connections_listen: i32,
    /// Total in-use inet sockets (`TCP + UDP + TCP6 + UDP6` from `/proc/net/sockstat*`).
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub connections_total: i32,
}

/// Load averages over 1, 5, and 15 minutes.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoadMetrics {
    /// 1-minute load average.
    pub load1: f64,
    /// 5-minute load average.
    pub load5: f64,
    /// 15-minute load average.
    pub load15: f64,
}

/// Host identity, OS, uptime, and process count metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostMetrics {
    /// OS platform (e.g., `"ubuntu"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub platform: String,
    /// OS family (e.g., `"debian"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub platform_family: String,
    /// OS version (e.g., `"24.04"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub platform_version: String,
    /// Kernel release string.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kernel_version: String,
    /// CPU architecture.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub kernel_arch: String,
    /// Operating system name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub os: String,
    /// Uptime in seconds.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub uptime_seconds: u64,
    /// Boot time (Unix epoch seconds).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub boot_time: u64,
    /// Stable host ID (`/etc/machine-id`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub host_id: String,
    /// Virtualization system (e.g., `"kvm"`, `"docker"`, `"vmware"`, `"xen"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub virtualization_system: String,
    /// Virtualization role (`"guest"` or `"host"`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub virtualization_role: String,
    /// Total running process count.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub num_processes: u64,
}

/// Combined infrastructure metrics block.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BasicInfrastructureMetrics {
    /// CPU metrics.
    pub cpu_metrics: Option<CpuMetrics>,
    /// Memory metrics.
    pub memory_metrics: Option<MemoryMetrics>,
    /// Disk partition metrics.
    pub disk_metrics: Option<Vec<BasicDiskMetrics>>,
    /// Network metrics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub network_metrics: Option<NetworkMetrics>,
    /// Load metrics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_metrics: Option<LoadMetrics>,
    /// Host metadata metrics.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host_metrics: Option<HostMetrics>,
}

/// Process entry included in a server monitor report.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerProcess {
    /// Process ID.
    pub pid: i32,
    /// Process name.
    pub name: String,
    /// Command line (truncated to 512 UTF-8 bytes).
    pub command: String,
    /// Interval CPU percentage (100 = 1 full core).
    #[serde(default, skip_serializing_if = "is_zero_f64")]
    pub cpu_percent: f64,
    /// Resident set size in bytes.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub memory_bytes: u64,
    /// Resident memory percentage of host RAM.
    #[serde(default, skip_serializing_if = "is_zero_f32")]
    pub memory_percent: f32,
    /// Process state string.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub status: String,
    /// Thread count.
    #[serde(default, skip_serializing_if = "is_zero_i32")]
    pub threads: i32,
    /// Process creation time in milliseconds since epoch.
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub create_time_ms: i64,
    /// Real UID username.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
}

/// Process filters sent by OneUptime on key verification and echoed back on ingest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchedProcesses {
    /// Process names (trimmed, lowercased, max 50).
    #[serde(default)]
    pub names: Vec<String>,
    /// Command strings (trimmed, lowercased, max 50).
    #[serde(default)]
    pub commands: Vec<String>,
    /// Process IDs as strings (trimmed, lowercased, max 50).
    #[serde(default)]
    pub pids: Vec<String>,
}

/// Normalizes a `WatchedProcesses` payload (trimmed, lowercased, deduplicated,
/// max 50 values per kind, max 4096 bytes per value).
pub fn normalize_watched_processes(raw: &WatchedProcesses) -> WatchedProcesses {
    fn norm_list(values: &[String]) -> Vec<String> {
        let mut kept = Vec::new();
        let mut seen = HashSet::new();
        for val in values {
            let v = val.trim().to_lowercase();
            if v.is_empty() || v.len() > MAX_WATCHED_VALUE_BYTES || !seen.insert(v.clone()) {
                continue;
            }
            kept.push(v);
            if kept.len() == MAX_WATCHED_VALUES_PER_KIND {
                break;
            }
        }
        kept
    }
    WatchedProcesses {
        names: norm_list(&raw.names),
        commands: norm_list(&raw.commands),
        pids: norm_list(&raw.pids),
    }
}

/// Exact JSON body inside `{"serverMonitorResponse": ...}`.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMonitorReport {
    /// Monitor secret key.
    pub secret_key: String,
    /// Collected infrastructure metrics.
    pub basic_infrastructure_metrics: BasicInfrastructureMetrics,
    /// UTC timestamp (`YYYY-MM-DDTHH:MM:SS.mmmZ`).
    pub request_received_at: String,
    /// Always `false` for full metric reports.
    pub only_check_request_received_at: bool,
    /// Top-100 processes + matched watched processes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub processes: Option<Vec<ServerProcess>>,
    /// Watched process filters searched during this report.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub watched_processes: Option<WatchedProcesses>,
    /// Hostname.
    pub hostname: String,
    /// Agent version string.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub agent_version: String,
}

impl std::fmt::Debug for ServerMonitorReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerMonitorReport")
            .field("secret_key", &"[REDACTED]")
            .field(
                "basic_infrastructure_metrics",
                &self.basic_infrastructure_metrics,
            )
            .field("request_received_at", &self.request_received_at)
            .field(
                "only_check_request_received_at",
                &self.only_check_request_received_at,
            )
            .field("processes", &self.processes)
            .field("watched_processes", &self.watched_processes)
            .field("hostname", &self.hostname)
            .field("agent_version", &self.agent_version)
            .finish()
    }
}

/// Wire envelope posted to `/server-monitor/response/ingest/<secret_key>`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMonitorIngestEnvelope {
    /// Inner report payload.
    pub server_monitor_response: ServerMonitorReport,
}

fn is_zero_f64(v: &f64) -> bool {
    *v == 0.0
}

fn is_zero_f32(v: &f32) -> bool {
    *v == 0.0
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

fn is_zero_i32(v: &i32) -> bool {
    *v == 0
}

fn is_zero_i64(v: &i64) -> bool {
    *v == 0
}

// ============================================================================
// Pure Linux /proc parsers (100% deterministic & testable with fixture text)
// ============================================================================

/// Raw CPU tick sample parsed from one `/proc/stat` `cpu*` line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CpuTimesSample {
    /// User ticks.
    pub user: u64,
    /// Nice ticks.
    pub nice: u64,
    /// System ticks.
    pub system: u64,
    /// Idle ticks.
    pub idle: u64,
    /// I/O wait ticks.
    pub iowait: u64,
    /// Hardware IRQ ticks.
    pub irq: u64,
    /// Software IRQ ticks.
    pub softirq: u64,
    /// Steal ticks.
    pub steal: u64,
}

impl CpuTimesSample {
    /// Total ticks across all accounted CPU states.
    pub const fn total(self) -> u64 {
        self.user
            .saturating_add(self.nice)
            .saturating_add(self.system)
            .saturating_add(self.idle)
            .saturating_add(self.iowait)
            .saturating_add(self.irq)
            .saturating_add(self.softirq)
            .saturating_add(self.steal)
    }

    /// Idle + iowait ticks.
    pub const fn idle_all(self) -> u64 {
        self.idle.saturating_add(self.iowait)
    }
}

/// Parsed snapshot of `/proc/stat`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcStatSnapshot {
    /// Aggregate `cpu` line.
    pub total: CpuTimesSample,
    /// Per-core `cpu0`, `cpu1`, ... lines.
    pub per_core: Vec<CpuTimesSample>,
    /// System boot time (`btime`) in Unix seconds.
    pub boot_time: u64,
}

/// Parses `/proc/stat` content into aggregate CPU times, per-core times, and `btime`.
pub fn parse_proc_stat_system(content: &str) -> Option<ProcStatSnapshot> {
    let mut snap = ProcStatSnapshot::default();
    let mut found_total = false;
    for line in content.lines() {
        let mut fields = line.split_whitespace();
        let Some(tag) = fields.next() else {
            continue;
        };
        if tag == "btime" {
            if let Some(v) = fields.next().and_then(|s| s.parse::<u64>().ok()) {
                snap.boot_time = v;
            }
            continue;
        }
        if tag == "cpu" || (tag.starts_with("cpu") && tag[3..].bytes().all(|b| b.is_ascii_digit()))
        {
            let nums: Vec<u64> = fields.filter_map(|s| s.parse::<u64>().ok()).collect();
            if nums.len() < 4 {
                continue;
            }
            let sample = CpuTimesSample {
                user: nums[0],
                nice: nums[1],
                system: nums[2],
                idle: nums[3],
                iowait: *nums.get(4).unwrap_or(&0),
                irq: *nums.get(5).unwrap_or(&0),
                softirq: *nums.get(6).unwrap_or(&0),
                steal: *nums.get(7).unwrap_or(&0),
            };
            if tag == "cpu" {
                snap.total = sample;
                found_total = true;
            } else {
                snap.per_core.push(sample);
            }
        }
    }
    if found_total {
        Some(snap)
    } else {
        None
    }
}

/// Computes delta CPU metrics between `prev` and `curr` `/proc/stat` snapshots.
pub fn compute_cpu_metrics(prev: &ProcStatSnapshot, curr: &ProcStatSnapshot) -> CpuMetrics {
    let pct = |delta: u64, total: u64| -> f64 {
        if total == 0 {
            0.0
        } else {
            ((delta as f64) / (total as f64) * 100.0).clamp(0.0, 100.0)
        }
    };
    let d_user = curr.total.user.saturating_sub(prev.total.user);
    let d_nice = curr.total.nice.saturating_sub(prev.total.nice);
    let d_sys = curr.total.system.saturating_sub(prev.total.system);
    let d_idle = curr.total.idle.saturating_sub(prev.total.idle);
    let d_iowait = curr.total.iowait.saturating_sub(prev.total.iowait);
    let d_irq = curr.total.irq.saturating_sub(prev.total.irq);
    let d_softirq = curr.total.softirq.saturating_sub(prev.total.softirq);
    let d_steal = curr.total.steal.saturating_sub(prev.total.steal);
    let d_total = curr.total.total().saturating_sub(prev.total.total());
    let d_busy =
        d_total.saturating_sub(curr.total.idle_all().saturating_sub(prev.total.idle_all()));

    let mut per_core = Vec::with_capacity(curr.per_core.len());
    for (idx, c) in curr.per_core.iter().enumerate() {
        if let Some(p) = prev.per_core.get(idx) {
            let ct = c.total().saturating_sub(p.total());
            let cb = ct.saturating_sub(c.idle_all().saturating_sub(p.idle_all()));
            per_core.push(pct(cb, ct));
        } else {
            per_core.push(0.0);
        }
    }

    CpuMetrics {
        percent_used: pct(d_busy, d_total),
        cores: curr.per_core.len().max(1),
        per_core_percent: per_core,
        time_user_percent: pct(d_user, d_total),
        time_system_percent: pct(d_sys, d_total),
        time_idle_percent: pct(d_idle, d_total),
        time_io_wait_percent: pct(d_iowait, d_total),
        time_steal_percent: pct(d_steal, d_total),
        time_nice_percent: pct(d_nice, d_total),
        time_irq_percent: pct(d_irq, d_total),
        time_soft_irq_percent: pct(d_softirq, d_total),
    }
}

/// Parses `/proc/meminfo` into [`MemoryMetrics`].
pub fn parse_proc_meminfo(content: &str) -> Option<MemoryMetrics> {
    let mut kv: HashMap<&str, u64> = HashMap::new();
    for line in content.lines() {
        if let Some((key, rest)) = line.split_once(':') {
            if let Some(num) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            {
                // /proc/meminfo reports values in KiB.
                kv.insert(key.trim(), num.saturating_mul(1024));
            }
        }
    }
    let total = *kv.get("MemTotal")?;
    if total == 0 {
        return None;
    }
    let mem_free = *kv.get("MemFree").unwrap_or(&0);
    let buffers = *kv.get("Buffers").unwrap_or(&0);
    let cached = kv
        .get("Cached")
        .copied()
        .unwrap_or(0)
        .saturating_add(kv.get("SReclaimable").copied().unwrap_or(0));
    let shmem = *kv.get("Shmem").unwrap_or(&0);
    let reclaimable_cached = cached.saturating_sub(shmem);
    // Prefer kernel MemAvailable (Linux 3.14+), matching gopsutil v4 and free(1):
    // Cached includes Shmem (PostgreSQL shared_buffers, tmpfs, /dev/shm) which cannot be reclaimed.
    let available = kv
        .get("MemAvailable")
        .copied()
        .map(|v| v.min(total))
        .unwrap_or_else(|| {
            mem_free
                .saturating_add(buffers)
                .saturating_add(reclaimable_cached)
                .min(total)
        });
    let used = total.saturating_sub(available);
    let percent_used = (used as f64 / total as f64) * 100.0;
    let percent_free = 100.0 - percent_used;

    let swap_total = *kv.get("SwapTotal").unwrap_or(&0);
    let swap_free = *kv.get("SwapFree").unwrap_or(&0);
    let swap_used = swap_total.saturating_sub(swap_free);
    let swap_percent_used = if swap_total > 0 {
        (swap_used as f64 / swap_total as f64) * 100.0
    } else {
        0.0
    };

    Some(MemoryMetrics {
        total,
        free: mem_free,
        used,
        percent_used,
        percent_free,
        available,
        buffers,
        cached,
        swap_total,
        swap_used,
        swap_free,
        swap_percent_used,
    })
}

/// Parses `/proc/loadavg` into [`LoadMetrics`].
pub fn parse_proc_loadavg(content: &str) -> Option<LoadMetrics> {
    let mut parts = content.split_whitespace();
    let load1 = parts.next()?.parse::<f64>().ok()?;
    let load5 = parts.next()?.parse::<f64>().ok()?;
    let load15 = parts.next()?.parse::<f64>().ok()?;
    Some(LoadMetrics {
        load1,
        load5,
        load15,
    })
}

/// Parses `/proc/uptime` returning integer uptime seconds.
pub fn parse_proc_uptime(content: &str) -> Option<u64> {
    let first = content.split_whitespace().next()?;
    let secs = first.parse::<f64>().ok()?;
    if secs.is_finite() && secs >= 0.0 {
        Some(secs.floor() as u64)
    } else {
        None
    }
}

/// Parses `/proc/net/dev`, excluding virtual interfaces via [`is_virtual_interface`].
pub fn parse_proc_net_dev(content: &str) -> NetworkMetrics {
    let mut metrics = NetworkMetrics::default();
    for line in content.lines().skip(2) {
        let Some((raw_name, rest)) = line.split_once(':') else {
            continue;
        };
        let iface = raw_name.trim();
        if iface.is_empty() || is_virtual_interface(iface) {
            continue;
        }
        let cols: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|s| s.parse::<u64>().ok())
            .collect();
        if cols.len() < 16 {
            continue;
        }
        let item = NetworkInterfaceMetrics {
            interface_name: iface.to_string(),
            bytes_received: cols[0],
            packets_received: cols[1],
            errors_in: cols[2],
            drops_in: cols[3],
            bytes_sent: cols[8],
            packets_sent: cols[9],
            errors_out: cols[10],
            drops_out: cols[11],
        };
        if item.bytes_received == 0
            && item.bytes_sent == 0
            && item.packets_received == 0
            && item.packets_sent == 0
        {
            continue;
        }
        metrics.total_bytes_received = metrics
            .total_bytes_received
            .saturating_add(item.bytes_received);
        metrics.total_bytes_sent = metrics.total_bytes_sent.saturating_add(item.bytes_sent);
        metrics.total_packets_received = metrics
            .total_packets_received
            .saturating_add(item.packets_received);
        metrics.total_packets_sent = metrics.total_packets_sent.saturating_add(item.packets_sent);
        metrics.interfaces.push(item);
    }
    metrics
}

fn parse_sockstat_inuse(content: &str, prefix: &str) -> Option<i32> {
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 || fields[0] != prefix {
            continue;
        }
        let mut idx = 1usize;
        while idx + 1 < fields.len() {
            if fields[idx] == "inuse" {
                if let Ok(val) = fields[idx + 1].parse::<i32>() {
                    if val >= 0 {
                        return Some(val);
                    }
                }
            }
            idx += 2;
        }
    }
    None
}

fn parse_snmp_curr_estab(content: &str) -> Option<i32> {
    let lines: Vec<&str> = content.lines().collect();
    for pair in lines.windows(2) {
        if !pair[0].starts_with("Tcp:") || !pair[1].starts_with("Tcp:") {
            continue;
        }
        let headers: Vec<&str> = pair[0].split_whitespace().collect();
        let values: Vec<&str> = pair[1].split_whitespace().collect();
        if headers.len() != values.len() {
            continue;
        }
        for (h, v) in headers.iter().zip(values.iter()) {
            if *h == "CurrEstab" {
                if let Ok(val) = v.parse::<i32>() {
                    if val >= 0 {
                        return Some(val);
                    }
                }
            }
        }
    }
    None
}

/// Parses `/proc/net/sockstat`, `/proc/net/sockstat6`, and `/proc/net/snmp` in O(1).
/// Returns `Some((total_connections, established_tcp))`.
pub fn parse_proc_socket_counts(sockstat: &str, sockstat6: &str, snmp: &str) -> Option<(i32, i32)> {
    let mut total = 0i32;
    let mut found = false;
    for (src, prefix) in [
        (sockstat, "TCP:"),
        (sockstat, "UDP:"),
        (sockstat6, "TCP6:"),
        (sockstat6, "UDP6:"),
    ] {
        if let Some(n) = parse_sockstat_inuse(src, prefix) {
            total = total.saturating_add(n);
            found = true;
        }
    }
    if !found {
        return None;
    }
    let established = parse_snmp_curr_estab(snmp).unwrap_or(0);
    Some((total, established))
}

/// Mount table entry parsed from `/proc/mounts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MountEntry {
    /// Device name (e.g., `"/dev/sda1"`).
    pub device: String,
    /// Mountpoint path (e.g., `"/"`).
    pub mountpoint: String,
    /// Filesystem type (e.g., `"ext4"`).
    pub fstype: String,
}

/// Parses `/proc/mounts` using `/proc/filesystems` physical-filesystem allowlist when provided.
pub fn parse_proc_mounts_with_filesystems(
    content: &str,
    allowed_fs: Option<&HashSet<String>>,
) -> Vec<MountEntry> {
    let mut entries = Vec::new();
    let mut seen_mounts = HashSet::new();
    let use_allowlist = allowed_fs.is_some_and(|set| !set.is_empty());
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let device = fields[0];
        let mountpoint = fields[1].replace("\\040", " ");
        let fstype = fields[2];
        let fstype_lower = fstype.trim().to_ascii_lowercase();
        let allowed = if use_allowlist {
            allowed_fs.is_some_and(|set| set.contains(&fstype_lower))
        } else {
            !is_pseudo_filesystem(fstype)
        };
        if mountpoint.is_empty()
            || !allowed
            || is_always_full_filesystem(fstype)
            || !seen_mounts.insert(mountpoint.clone())
        {
            continue;
        }
        entries.push(MountEntry {
            device: device.to_string(),
            mountpoint,
            fstype: fstype.to_string(),
        });
    }
    entries
}

/// Parses `/proc/self/mountinfo` into a `mountpoint -> "major:minor"` device ID map,
/// enabling `/dev/root` and device-mapper resolution against `/proc/diskstats`.
pub fn parse_proc_mountinfo_dev_ids(content: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 5 {
            continue;
        }
        let maj_min = fields[2];
        let mountpoint = fields[4].replace("\\040", " ");
        if maj_min.contains(':') && !mountpoint.is_empty() {
            map.insert(mountpoint, maj_min.to_string());
        }
    }
    map
}

/// Parses `/proc/diskstats` keyed by `"major:minor"` in addition to kernel device name.
pub fn parse_proc_diskstats_by_dev_id(content: &str) -> HashMap<String, DiskIoStat> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 13 {
            continue;
        }
        let dev_id = format!("{}:{}", f[0], f[1]);
        let read_count = f[3].parse::<u64>().unwrap_or(0);
        let sectors_read = f[5].parse::<u64>().unwrap_or(0);
        let write_count = f[7].parse::<u64>().unwrap_or(0);
        let sectors_written = f[9].parse::<u64>().unwrap_or(0);
        let io_time_ms = f[12].parse::<u64>().unwrap_or(0);
        map.insert(
            dev_id,
            DiskIoStat {
                read_count,
                read_bytes: sectors_read.saturating_mul(512),
                write_count,
                write_bytes: sectors_written.saturating_mul(512),
                io_time_ms,
            },
        );
    }
    map
}

/// Block device I/O counters parsed from `/proc/diskstats`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskIoStat {
    /// Completed read ops.
    pub read_count: u64,
    /// Bytes read (`sectors_read * 512`).
    pub read_bytes: u64,
    /// Completed write ops.
    pub write_count: u64,
    /// Bytes written (`sectors_written * 512`).
    pub write_bytes: u64,
    /// Milliseconds spent doing I/O.
    pub io_time_ms: u64,
}

/// Parses `/proc/diskstats` keyed by kernel device name (e.g., `"sda1"`, `"nvme0n1p1"`).
pub fn parse_proc_diskstats(content: &str) -> HashMap<String, DiskIoStat> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let f: Vec<&str> = line.split_whitespace().collect();
        if f.len() < 13 {
            continue;
        }
        let dev = f[2];
        let read_count = f[3].parse::<u64>().unwrap_or(0);
        let sectors_read = f[5].parse::<u64>().unwrap_or(0);
        let write_count = f[7].parse::<u64>().unwrap_or(0);
        let sectors_written = f[9].parse::<u64>().unwrap_or(0);
        let io_time_ms = f[12].parse::<u64>().unwrap_or(0);
        map.insert(
            dev.to_string(),
            DiskIoStat {
                read_count,
                read_bytes: sectors_read.saturating_mul(512),
                write_count,
                write_bytes: sectors_written.saturating_mul(512),
                io_time_ms,
            },
        );
    }
    map
}

/// Looks up I/O counters for a partition device (full path, symlink target such as
/// `/dev/mapper/* -> /dev/dm-*`, or basename after `/` or `\`).
pub fn lookup_disk_io<'a>(
    counters: &'a HashMap<String, DiskIoStat>,
    device: &str,
) -> Option<&'a DiskIoStat> {
    if let Some(io) = counters.get(device) {
        return Some(io);
    }
    let trimmed = device.trim_end_matches(['/', '\\']);
    if let Some(io) = counters.get(trimmed) {
        return Some(io);
    }
    if let Some(pos) = trimmed.rfind(['/', '\\']) {
        if let Some(io) = counters.get(&trimmed[pos + 1..]) {
            return Some(io);
        }
    }
    // Resolve symlinks (e.g. /dev/mapper/vg-root -> /dev/dm-0, /dev/disk/by-uuid/* -> /dev/nvme0n1p1)
    if trimmed.starts_with('/') {
        if let Ok(real_path) = fs::canonicalize(trimmed) {
            if let Some(base) = real_path.file_name().and_then(|s| s.to_str()) {
                if let Some(io) = counters.get(base) {
                    return Some(io);
                }
            }
        }
    }
    None
}

/// Runs `stat -f` for `mountpoint` with a hard wall-clock timeout so a hung network
/// or stale mount can never stall metric reporting.
pub fn statfs_mount_with_timeout(
    mountpoint: &str,
    timeout: Duration,
) -> Option<(u64, u64, u64, f64, f64)> {
    let mut child = Command::new("stat")
        .args(["-f", "-c", "%S %b %f %a", mountpoint])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let mut stdout = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = pipe.read_to_string(&mut stdout);
                }
                return parse_statfs_line(&stdout);
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    warn!(
                        mountpoint = %mountpoint,
                        timeout_secs = timeout.as_secs(),
                        "timed out reading filesystem usage; skipping mount"
                    );
                    return None;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

/// Detects virtualization system and role on Linux from DMI/cgroup/cpuinfo markers.
pub fn detect_linux_virtualization(
    cgroup: Option<&str>,
    dmi_product: Option<&str>,
    sys_vendor: Option<&str>,
    cpuinfo: Option<&str>,
    has_dockerenv: bool,
) -> (String, String) {
    if has_dockerenv {
        return ("docker".to_string(), "guest".to_string());
    }
    if let Some(cg) = cgroup {
        let lower = cg.to_ascii_lowercase();
        if lower.contains("docker") {
            return ("docker".to_string(), "guest".to_string());
        }
        if lower.contains("kubepods") {
            return ("kubernetes".to_string(), "guest".to_string());
        }
        if lower.contains("lxc") {
            return ("lxc".to_string(), "guest".to_string());
        }
    }
    let combined_dmi = format!(
        "{} {}",
        dmi_product.unwrap_or_default(),
        sys_vendor.unwrap_or_default()
    )
    .to_ascii_lowercase();
    if combined_dmi.contains("kvm")
        || combined_dmi.contains("qemu")
        || combined_dmi.contains("bochs")
        || combined_dmi.contains("openstack")
    {
        return ("kvm".to_string(), "guest".to_string());
    }
    if combined_dmi.contains("vmware") {
        return ("vmware".to_string(), "guest".to_string());
    }
    if combined_dmi.contains("virtualbox") || combined_dmi.contains("innotek") {
        return ("vbox".to_string(), "guest".to_string());
    }
    if combined_dmi.contains("hyper-v")
        || combined_dmi.contains("microsoft corporation")
        || combined_dmi.contains("virtual machine")
    {
        return ("hyperv".to_string(), "guest".to_string());
    }
    if combined_dmi.contains("xen") || combined_dmi.contains("amazon ec2") {
        return ("xen".to_string(), "guest".to_string());
    }
    if combined_dmi.contains("google") {
        return ("gce".to_string(), "guest".to_string());
    }
    if let Some(cpu) = cpuinfo {
        if cpu.contains("hypervisor") {
            return ("kvm".to_string(), "guest".to_string());
        }
    }
    (String::new(), String::new())
}

#[cfg(test)]
mod mac_bsd_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod windows_tests;
