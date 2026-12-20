//! Native Linux host collector replacing Go `agents/InfrastructureAgent`.
//!
//! Wire-compatible with OneUptime's `/server-monitor/secret-key/verify/<key>`
//! and `/server-monitor/response/ingest/<key>` endpoints:
//! - Exact `ServerMonitorReport` JSON schema wrapped in `{"serverMonitorResponse": ...}`
//! - Gzipped POST every 30s with startup jitter `[0, 10s)` and exponential backoff
//! - Key verification retries 408/429/5xx/network doubling `5s -> 5m`, exits on 4xx or refused redirect
//! - Watched processes sync (max 50/kind, max 4096 B/value, trimmed & lowercased)
//! - Native Linux `/proc` & `/sys` readers (zero `unsafe`)

use crate::config::{ConfigError, HostConfigFile};
use crate::framework::{
    build_http_client, is_redirect_refused_error, parse_retry_after, AgentError, AgentResult,
    Collector, CollectorContext, MAX_RETRY_AFTER_SECS, MIN_RETRY_AFTER_SECS,
};
use crate::otlp::gzip_bytes;
use crate::redact::{mask_secret, redact_secret, REDACTED_PLACEHOLDER};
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

/// Exact virtual interface exclusion regex matching `InfrastructureAgent/utils/network.go`.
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
            let v = val.trim().to_ascii_lowercase();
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
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    let available = kv.get("MemAvailable").copied().unwrap_or_else(|| {
        mem_free
            .saturating_add(buffers)
            .saturating_add(cached)
            .min(total)
    });
    let used = total
        .saturating_sub(mem_free)
        .saturating_sub(buffers)
        .saturating_sub(cached);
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

/// Parses `/proc/mounts`, filtering out always-full and pseudo/network filesystems and deduplicating mountpoints.
pub fn parse_proc_mounts(content: &str) -> Vec<MountEntry> {
    parse_proc_mounts_with_filesystems(content, None)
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

// ============================================================================
// Cross-platform (macOS & Windows) pure parsers + native readers
// ============================================================================

/// Parses macOS `vm_stat` output given `total_bytes` (`sysctl -n hw.memsize`).
pub fn parse_macos_vm_stat(content: &str, total_bytes: u64) -> Option<MemoryMetrics> {
    if total_bytes == 0 {
        return None;
    }
    let mut page_size = 4096u64;
    let mut pages_free = 0u64;
    let mut pages_inactive = 0u64;
    let mut pages_speculative = 0u64;
    let mut pages_purgeable = 0u64;
    for line in content.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(pos) = lower.find("page size of ") {
            let rest = &lower[pos + "page size of ".len()..];
            if let Some(num) = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok())
            {
                if num > 0 {
                    page_size = num;
                }
            }
            continue;
        }
        let Some((key, val_raw)) = line.split_once(':') else {
            continue;
        };
        let count = val_raw
            .trim()
            .trim_end_matches('.')
            .parse::<u64>()
            .unwrap_or(0);
        match key.trim().to_ascii_lowercase().as_str() {
            "pages free" => pages_free = count,
            "pages inactive" => pages_inactive = count,
            "pages speculative" => pages_speculative = count,
            "pages purgeable" => pages_purgeable = count,
            _ => {}
        }
    }
    let free = pages_free.saturating_mul(page_size);
    let available = pages_free
        .saturating_add(pages_inactive)
        .saturating_add(pages_speculative)
        .saturating_add(pages_purgeable)
        .saturating_mul(page_size)
        .min(total_bytes);
    let used = total_bytes.saturating_sub(available);
    let percent_used = (used as f64 / total_bytes as f64) * 100.0;
    let percent_free = 100.0 - percent_used;
    Some(MemoryMetrics {
        total: total_bytes,
        free,
        used,
        percent_used,
        percent_free,
        available,
        ..MemoryMetrics::default()
    })
}

/// Parses macOS `sysctl -n vm.loadavg` output (e.g. `"{ 1.25 0.90 0.55 }"`).
pub fn parse_macos_loadavg(content: &str) -> Option<LoadMetrics> {
    let cleaned = content.trim().trim_matches(|c| c == '{' || c == '}');
    parse_proc_loadavg(cleaned)
}

/// Parses macOS `top -l 1 -n 0` `CPU usage:` line into [`CpuMetrics`].
pub fn parse_macos_top_cpu(content: &str, cores: usize) -> Option<CpuMetrics> {
    for line in content.lines() {
        let trimmed = line.trim();
        let Some(rest) = trimmed.strip_prefix("CPU usage:") else {
            continue;
        };
        let mut user = 0.0f64;
        let mut sys = 0.0f64;
        let mut idle = 0.0f64;
        for part in rest.split(',') {
            let p = part.trim();
            let pct = p
                .split('%')
                .next()
                .and_then(|n| n.trim().parse::<f64>().ok())
                .unwrap_or(0.0);
            if p.contains("user") {
                user = pct;
            } else if p.contains("sys") {
                sys = pct;
            } else if p.contains("idle") {
                idle = pct;
            }
        }
        let used = (user + sys).clamp(0.0, 100.0);
        return Some(CpuMetrics {
            percent_used: used,
            cores: cores.max(1),
            time_user_percent: user,
            time_system_percent: sys,
            time_idle_percent: idle,
            ..CpuMetrics::default()
        });
    }
    None
}

/// Parses FreeBSD or OpenBSD `sysctl -n kern.cp_time` output into [`CpuMetrics`].
///
/// FreeBSD emits 5 space-separated tick counters (`user nice sys intr idle`).
/// OpenBSD emits 5 or 6 comma-separated tick counters (`user,nice,sys,spin,intr,idle`
/// or `user,nice,sys,intr,idle`).
pub fn parse_bsd_cp_time(content: &str, cores: usize) -> Option<CpuMetrics> {
    let vals: Vec<u64> = content
        .trim()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    let (user, nice, sys, intr, idle) = match vals.as_slice() {
        [u, n, s, i, id] => (*u, *n, *s, *i, *id),
        [u, n, s, spin, i, id] => (*u, *n, s.saturating_add(*spin), *i, *id),
        _ => return None,
    };
    let total = user
        .saturating_add(nice)
        .saturating_add(sys)
        .saturating_add(intr)
        .saturating_add(idle);
    if total == 0 {
        return None;
    }
    let total_f = total as f64;
    let pct = |v: u64| (v as f64 / total_f) * 100.0;
    let idle_pct = pct(idle);
    let used_pct = (100.0 - idle_pct).clamp(0.0, 100.0);
    Some(CpuMetrics {
        percent_used: used_pct,
        cores: cores.max(1),
        time_user_percent: pct(user),
        time_nice_percent: pct(nice),
        time_system_percent: pct(sys),
        time_irq_percent: pct(intr),
        time_idle_percent: idle_pct,
        ..CpuMetrics::default()
    })
}

/// Parses FreeBSD or OpenBSD `sysctl -n vm.loadavg` output (e.g. `"{ 0.42 0.31 0.25 }"`
/// or `"0.42 0.31 0.25"`).
pub fn parse_bsd_loadavg(content: &str) -> Option<LoadMetrics> {
    parse_macos_loadavg(content)
}

/// Builds [`MemoryMetrics`] from FreeBSD `hw.physmem` and `vm.stats.vm.*` page counters.
pub fn parse_freebsd_vm_memory(
    total_bytes: u64,
    page_size: u64,
    free_pages: u64,
    inactive_pages: u64,
    cache_pages: u64,
    laundry_pages: u64,
) -> Option<MemoryMetrics> {
    if total_bytes == 0 || page_size == 0 {
        return None;
    }
    let free = free_pages.saturating_mul(page_size);
    let reclaimable = inactive_pages
        .saturating_add(cache_pages)
        .saturating_add(laundry_pages)
        .saturating_mul(page_size);
    let available = free.saturating_add(reclaimable).min(total_bytes);
    let used = total_bytes.saturating_sub(available);
    let percent_used = (used as f64 / total_bytes as f64) * 100.0;
    let percent_free = (100.0 - percent_used).clamp(0.0, 100.0);
    Some(MemoryMetrics {
        total: total_bytes,
        free,
        used,
        percent_used,
        percent_free,
        available,
        cached: cache_pages.saturating_mul(page_size),
        ..MemoryMetrics::default()
    })
}

/// Parses a human-sized token from OpenBSD `top` (e.g. `256M`, `4096K`, `2G`, `512B`).
fn parse_bsd_human_bytes(token: &str) -> Option<u64> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (num_str, mult) = match trimmed.as_bytes().last().copied() {
        Some(b'B' | b'b') => (&trimmed[..trimmed.len() - 1], 1u64),
        Some(b'K' | b'k') => (&trimmed[..trimmed.len() - 1], 1024u64),
        Some(b'M' | b'm') => (&trimmed[..trimmed.len() - 1], 1024u64 * 1024),
        Some(b'G' | b'g') => (&trimmed[..trimmed.len() - 1], 1024u64 * 1024 * 1024),
        Some(b'T' | b't') => (&trimmed[..trimmed.len() - 1], 1024u64 * 1024 * 1024 * 1024),
        _ => (trimmed, 1u64),
    };
    let val = num_str.parse::<f64>().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    Some((val * mult as f64) as u64)
}

/// Parses OpenBSD `top -b -d1` `Memory:` line (e.g.
/// `"Memory: Real: 256M/1024M act/tot Free: 3000M Cache: 512M Swap: 10M/4096M"`)
/// into [`MemoryMetrics`].
pub fn parse_openbsd_top_memory(total_bytes: u64, content: &str) -> Option<MemoryMetrics> {
    if total_bytes == 0 {
        return None;
    }
    let line = content
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("Memory:"))?;
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let mut free = 0u64;
    let mut cached = 0u64;
    let mut swap_used = 0u64;
    let mut swap_total = 0u64;
    let mut saw_free = false;
    for pair in tokens.windows(2) {
        match pair[0] {
            "Free:" => {
                if let Some(b) = parse_bsd_human_bytes(pair[1]) {
                    free = b;
                    saw_free = true;
                }
            }
            "Cache:" => {
                if let Some(b) = parse_bsd_human_bytes(pair[1]) {
                    cached = b;
                }
            }
            "Swap:" => {
                if let Some((used_s, tot_s)) = pair[1].split_once('/') {
                    swap_used = parse_bsd_human_bytes(used_s).unwrap_or(0);
                    swap_total = parse_bsd_human_bytes(tot_s).unwrap_or(0);
                }
            }
            _ => {}
        }
    }
    if !saw_free {
        return None;
    }
    let available = free.saturating_add(cached).min(total_bytes);
    let used = total_bytes.saturating_sub(available);
    let percent_used = (used as f64 / total_bytes as f64) * 100.0;
    let percent_free = (100.0 - percent_used).clamp(0.0, 100.0);
    let swap_free = swap_total.saturating_sub(swap_used);
    let swap_percent_used = if swap_total > 0 {
        (swap_used as f64 / swap_total as f64) * 100.0
    } else {
        0.0
    };
    Some(MemoryMetrics {
        total: total_bytes,
        free,
        used,
        percent_used,
        percent_free,
        available,
        cached,
        swap_total,
        swap_used,
        swap_free,
        swap_percent_used,
        ..MemoryMetrics::default()
    })
}

/// Parses FreeBSD (`"{ sec = 1700000000, usec = 12345 } ..."`) or OpenBSD (`"1700000000"`)
/// `sysctl -n kern.boottime` into `(boot_time_secs, uptime_seconds)`.
pub fn parse_bsd_boottime(content: &str, now_secs: u64) -> Option<(u64, u64)> {
    let trimmed = content.trim();
    let boot = if let Some(idx) = trimmed.find("sec =") {
        let rest = trimmed[idx + "sec =".len()..].trim_start();
        rest.split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<u64>().ok())?
    } else {
        trimmed
            .split(|c: char| !c.is_ascii_digit())
            .find(|s| !s.is_empty())
            .and_then(|s| s.parse::<u64>().ok())?
    };
    Some((boot, now_secs.saturating_sub(boot)))
}

/// Parses POSIX `df -kP` output into [`BasicDiskMetrics`] (used on macOS and BSDs).
pub fn parse_df_posix_disks(content: &str) -> Vec<BasicDiskMetrics> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for line in content.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 {
            continue;
        }
        let device = fields[0];
        if !device.starts_with('/') {
            continue;
        }
        let Ok(blocks_kb) = fields[1].parse::<u64>() else {
            continue;
        };
        let Ok(used_kb) = fields[2].parse::<u64>() else {
            continue;
        };
        let Ok(avail_kb) = fields[3].parse::<u64>() else {
            continue;
        };
        let mountpoint = fields[5..].join(" ");
        if mountpoint.is_empty() || !seen.insert(mountpoint.clone()) {
            continue;
        }
        let total = blocks_kb.saturating_mul(1024);
        let used = used_kb.saturating_mul(1024);
        let free = avail_kb.saturating_mul(1024);
        let usable = used.saturating_add(free);
        let (percent_used, percent_free) = if usable > 0 {
            let pu = (used as f64 / usable as f64) * 100.0;
            (pu, 100.0 - pu)
        } else {
            (0.0, 0.0)
        };
        out.push(BasicDiskMetrics {
            total,
            free,
            used,
            disk_path: mountpoint,
            percent_used,
            percent_free,
            device: device.to_string(),
            ..BasicDiskMetrics::default()
        });
    }
    out
}

/// Parses `ps -axo pid=,pcpu=,rss=,state=,user=,comm=,args=` output (used on macOS).
pub fn parse_ps_processes(content: &str, total_memory_bytes: u64) -> Vec<ServerProcess> {
    let mut out = Vec::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 {
            continue;
        }
        let Ok(pid) = fields[0].parse::<i32>() else {
            continue;
        };
        if pid <= 0 {
            continue;
        }
        let cpu_percent = fields[1].parse::<f64>().unwrap_or(0.0);
        let rss_kb = fields[2].parse::<u64>().unwrap_or(0);
        let memory_bytes = rss_kb.saturating_mul(1024);
        let memory_percent = if total_memory_bytes > 0 {
            (100.0 * (memory_bytes as f64) / (total_memory_bytes as f64)) as f32
        } else {
            0.0
        };
        let state_ch = fields[3].chars().next().unwrap_or('S');
        let username = fields[4].to_string();
        let name = fields[5]
            .rsplit('/')
            .next()
            .unwrap_or(fields[5])
            .to_string();
        let raw_cmd = if fields.len() > 6 {
            fields[6..].join(" ")
        } else {
            name.clone()
        };
        let command = truncate_utf8_bytes(&raw_cmd, MAX_PROCESS_CMDLINE_BYTES).to_string();
        out.push(ServerProcess {
            pid,
            name,
            command,
            cpu_percent,
            memory_bytes,
            memory_percent,
            status: linux_process_state_word(state_ch),
            threads: 1,
            create_time_ms: 0,
            username,
        });
    }
    out
}

/// Parses a structured JSON snapshot produced by the Windows PowerShell CIM probe.
pub fn parse_windows_cim_snapshot(
    content: &str,
) -> Option<(String, BasicInfrastructureMetrics, Vec<ServerProcess>)> {
    let val: serde_json::Value = serde_json::from_str(content).ok()?;
    let hostname = val
        .get("hostname")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();
    let cpu_metrics = val.get("cpu").map(|c| CpuMetrics {
        percent_used: c
            .get("percentUsed")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .clamp(0.0, 100.0),
        cores: c.get("cores").and_then(|v| v.as_u64()).unwrap_or(1).max(1) as usize,
        ..CpuMetrics::default()
    });
    let memory_metrics = val.get("memory").and_then(|m| {
        let total = m.get("total").and_then(|v| v.as_u64())?;
        if total == 0 {
            return None;
        }
        let free = m.get("free").and_then(|v| v.as_u64()).unwrap_or(0);
        let used = total.saturating_sub(free);
        let percent_used = (used as f64 / total as f64) * 100.0;
        Some(MemoryMetrics {
            total,
            free,
            used,
            percent_used,
            percent_free: 100.0 - percent_used,
            available: free,
            ..MemoryMetrics::default()
        })
    });
    let disk_metrics = val.get("disks").and_then(|d| d.as_array()).map(|arr| {
        arr.iter()
            .filter_map(|item| {
                let total = item.get("total").and_then(|v| v.as_u64())?;
                if total == 0 {
                    return None;
                }
                let free = item.get("free").and_then(|v| v.as_u64()).unwrap_or(0);
                let used = total.saturating_sub(free);
                let percent_used = (used as f64 / total as f64) * 100.0;
                let disk_path = item
                    .get("diskPath")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                let fstype = item
                    .get("fstype")
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string();
                Some(BasicDiskMetrics {
                    total,
                    free,
                    used,
                    disk_path: disk_path.clone(),
                    percent_used,
                    percent_free: 100.0 - percent_used,
                    device: disk_path,
                    fstype,
                    ..BasicDiskMetrics::default()
                })
            })
            .collect::<Vec<_>>()
    });
    let total_mem = memory_metrics.as_ref().map_or(0, |m| m.total);
    let processes: Vec<ServerProcess> = val
        .get("processes")
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    let pid = item.get("pid").and_then(|v| v.as_i64())? as i32;
                    if pid <= 0 {
                        return None;
                    }
                    let name = item
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let command = truncate_utf8_bytes(
                        item.get("command")
                            .and_then(|v| v.as_str())
                            .unwrap_or(&name),
                        MAX_PROCESS_CMDLINE_BYTES,
                    )
                    .to_string();
                    let mem = item
                        .get("memoryBytes")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(0);
                    let mem_pct = if total_mem > 0 {
                        (100.0 * (mem as f64) / (total_mem as f64)) as f32
                    } else {
                        0.0
                    };
                    Some(ServerProcess {
                        pid,
                        name,
                        command,
                        cpu_percent: item
                            .get("cpuPercent")
                            .and_then(|v| v.as_f64())
                            .unwrap_or(0.0),
                        memory_bytes: mem,
                        memory_percent: mem_pct,
                        status: "running".to_string(),
                        threads: item.get("threads").and_then(|v| v.as_i64()).unwrap_or(1) as i32,
                        create_time_ms: 0,
                        username: String::new(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let host_metrics = Some(HostMetrics {
        platform: val
            .get("platform")
            .and_then(|v| v.as_str())
            .unwrap_or("windows")
            .to_string(),
        platform_family: "Standalone Workstation".to_string(),
        platform_version: val
            .get("platformVersion")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        kernel_version: val
            .get("kernelVersion")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        kernel_arch: std::env::consts::ARCH.to_string(),
        os: "windows".to_string(),
        uptime_seconds: val
            .get("uptimeSeconds")
            .and_then(|v| v.as_u64())
            .unwrap_or(0),
        boot_time: 0,
        host_id: String::new(),
        virtualization_system: String::new(),
        virtualization_role: String::new(),
        num_processes: processes.len() as u64,
    });
    Some((
        hostname,
        BasicInfrastructureMetrics {
            cpu_metrics,
            memory_metrics,
            disk_metrics,
            network_metrics: None,
            load_metrics: None,
            host_metrics,
        },
        processes,
    ))
}

/// Parses `stat -f -c '%S %b %f %a'` output (`frsize`, `blocks`, `bfree`, `bavail`)
/// into `(total, free, used, percent_used, percent_free)`.
pub fn parse_statfs_line(line: &str) -> Option<(u64, u64, u64, f64, f64)> {
    let nums: Vec<u64> = line
        .split_whitespace()
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    if nums.len() < 4 {
        return None;
    }
    let frsize = nums[0];
    let blocks = nums[1];
    let bfree = nums[2];
    let bavail = nums[3];
    let total = blocks.saturating_mul(frsize);
    let free = bavail.saturating_mul(frsize);
    let used = blocks.saturating_sub(bfree).saturating_mul(frsize);
    let usable = used.saturating_add(free);
    let (percent_used, percent_free) = if usable > 0 {
        let pu = (used as f64 / usable as f64) * 100.0;
        (pu, 100.0 - pu)
    } else {
        (0.0, 0.0)
    };
    Some((total, free, used, percent_used, percent_free))
}

/// Truncates `s` to at most `max_bytes` bytes without splitting a UTF-8 codepoint.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// Raw fields parsed from `/proc/<pid>/stat`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProcPidStat {
    /// Process name inside `(...)`.
    pub comm: String,
    /// Single-character kernel state (`R`, `S`, `D`, `Z`, ...).
    pub state: char,
    /// User ticks (`utime`, field 14).
    pub user_ticks: u64,
    /// System ticks (`stime`, field 15).
    pub system_ticks: u64,
    /// Thread count (`num_threads`, field 20).
    pub threads: i32,
    /// Start time ticks since boot (`starttime`, field 22).
    pub start_ticks: u64,
    /// Resident pages (`rss`, field 24).
    pub resident_pages: u64,
}

/// Parses a single `/proc/<pid>/stat` line (handling parentheses/spaces inside `comm`).
pub fn parse_proc_pid_stat(content: &str) -> Option<ProcPidStat> {
    let open = content.find('(')?;
    let close = content.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = content[open + 1..close].to_string();
    let rest = content[close + 1..].trim();
    // Fields after `(comm)` start at field 3 (`state`).
    let fields: Vec<&str> = rest.split_whitespace().collect();
    if fields.len() < 22 {
        return None;
    }
    let state = fields[0].chars().next().unwrap_or('?');
    let user_ticks = fields[11].parse::<u64>().ok()?;
    let system_ticks = fields[12].parse::<u64>().ok()?;
    let threads = fields[17].parse::<i32>().unwrap_or(1);
    let start_ticks = fields[19].parse::<u64>().ok()?;
    let resident_pages = fields[21].parse::<u64>().ok()?;
    Some(ProcPidStat {
        comm,
        state,
        user_ticks,
        system_ticks,
        threads,
        start_ticks,
        resident_pages,
    })
}

/// Parses real UID from `/proc/<pid>/status`.
pub fn parse_proc_status_uid(content: &str) -> Option<u32> {
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            return rest.split_whitespace().next()?.parse::<u32>().ok();
        }
    }
    None
}

/// Parses `/etc/passwd` into a `uid -> username` lookup map.
pub fn parse_etc_passwd(content: &str) -> HashMap<u32, String> {
    let mut map = HashMap::new();
    for line in content.lines() {
        let mut parts = line.split(':');
        if let (Some(name), Some(_pw), Some(uid_str)) = (parts.next(), parts.next(), parts.next()) {
            if let Ok(uid) = uid_str.parse::<u32>() {
                map.insert(uid, name.to_string());
            }
        }
    }
    map
}

/// Parses `/etc/os-release` into `(platform, platform_family, platform_version)`.
pub fn parse_os_release(content: &str) -> (String, String, String) {
    let mut id = String::new();
    let mut id_like = String::new();
    let mut version_id = String::new();
    for line in content.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let cleaned = v.trim().trim_matches('"').trim_matches('\'').to_string();
        match k.trim() {
            "ID" => id = cleaned,
            "ID_LIKE" => id_like = cleaned,
            "VERSION_ID" => version_id = cleaned,
            _ => {}
        }
    }
    let family = id_like
        .split_whitespace()
        .next()
        .unwrap_or(id.as_str())
        .to_string();
    (id, family, version_id)
}

#[derive(Debug, Clone, Copy)]
struct ProcessCpuReading {
    create_time_ms: i64,
    cpu_seconds: f64,
    at: Instant,
}

/// Stateful Linux `/proc` & `/sys` collector that tracks interval deltas for CPU
/// and per-process CPU% across 30s ticks.
#[derive(Debug)]
pub struct LinuxMetricsReader {
    proc_root: PathBuf,
    etc_root: PathBuf,
    clock_ticks_per_sec: u64,
    page_size: u64,
    prev_cpu: Mutex<Option<ProcStatSnapshot>>,
    prev_procs: Mutex<HashMap<i32, ProcessCpuReading>>,
    passwd_cache: HashMap<u32, String>,
}

impl Default for LinuxMetricsReader {
    fn default() -> Self {
        Self::new("/proc", "/etc")
    }
}

impl LinuxMetricsReader {
    /// Creates a metrics reader rooted at `proc_root` and `etc_root` (allowing synthetic test fixtures).
    pub fn new(proc_root: impl Into<PathBuf>, etc_root: impl Into<PathBuf>) -> Self {
        let proc_path = proc_root.into();
        let etc_path = etc_root.into();
        let (page_size, clock_ticks_per_sec) = detect_system_page_size_and_clk_tck(&proc_path);
        let passwd_cache = fs::read_to_string(etc_path.join("passwd"))
            .map(|c| parse_etc_passwd(&c))
            .unwrap_or_default();
        Self {
            proc_root: proc_path,
            etc_root: etc_path,
            clock_ticks_per_sec,
            page_size,
            prev_cpu: Mutex::new(None),
            prev_procs: Mutex::new(HashMap::new()),
            passwd_cache,
        }
    }

    /// Creates a metrics reader with explicit `page_size` and `clock_ticks_per_sec` (for tests).
    pub fn with_system_params(
        proc_root: impl Into<PathBuf>,
        etc_root: impl Into<PathBuf>,
        page_size: u64,
        clock_ticks_per_sec: u64,
    ) -> Self {
        let mut reader = Self::new(proc_root, etc_root);
        reader.page_size = page_size.max(1);
        reader.clock_ticks_per_sec = clock_ticks_per_sec.max(1);
        reader
    }

    /// Returns the detected OS page size in bytes.
    pub const fn page_size(&self) -> u64 {
        self.page_size
    }

    /// Returns the detected OS clock ticks per second (`CLK_TCK`).
    pub const fn clock_ticks_per_sec(&self) -> u64 {
        self.clock_ticks_per_sec
    }

    /// Reads hostname from `/proc/sys/kernel/hostname` (with OS command fallback on live host).
    pub fn read_hostname(&self) -> String {
        if let Some(name) = fs::read_to_string(self.proc_root.join("sys/kernel/hostname"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            return name;
        }
        if self.proc_root == Path::new("/proc") {
            if let Some(name) = Command::new("hostname")
                .output()
                .ok()
                .filter(|o| o.status.success())
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
            {
                return name;
            }
        }
        "unknown".to_string()
    }

    /// Reads interval CPU metrics from `/proc/stat`.
    pub fn read_cpu(&self) -> Option<CpuMetrics> {
        let raw = fs::read_to_string(self.proc_root.join("stat")).ok()?;
        let curr = parse_proc_stat_system(&raw)?;
        let mut prev_guard = self.prev_cpu.lock();
        let metrics = match prev_guard.as_ref() {
            Some(prev) => compute_cpu_metrics(prev, &curr),
            None => CpuMetrics {
                percent_used: 0.0,
                cores: curr.per_core.len().max(1),
                per_core_percent: vec![0.0; curr.per_core.len()],
                ..CpuMetrics::default()
            },
        };
        *prev_guard = Some(curr);
        Some(metrics)
    }

    /// Reads memory metrics from `/proc/meminfo`.
    pub fn read_memory(&self) -> Option<MemoryMetrics> {
        let raw = fs::read_to_string(self.proc_root.join("meminfo")).ok()?;
        parse_proc_meminfo(&raw)
    }

    /// Reads load averages from `/proc/loadavg`.
    pub fn read_load(&self) -> Option<LoadMetrics> {
        let raw = fs::read_to_string(self.proc_root.join("loadavg")).ok()?;
        parse_proc_loadavg(&raw)
    }

    /// Reads network interface counters and O(1) socket counts.
    pub fn read_network(&self) -> Option<NetworkMetrics> {
        let dev = fs::read_to_string(self.proc_root.join("net/dev")).ok()?;
        let mut metrics = parse_proc_net_dev(&dev);
        if let Ok(sockstat) = fs::read_to_string(self.proc_root.join("net/sockstat")) {
            let sockstat6 =
                fs::read_to_string(self.proc_root.join("net/sockstat6")).unwrap_or_default();
            let snmp = fs::read_to_string(self.proc_root.join("net/snmp")).unwrap_or_default();
            if let Some((total, established)) =
                parse_proc_socket_counts(&sockstat, &sockstat6, &snmp)
            {
                metrics.connections_total = total;
                metrics.connections_established = established;
            }
        }
        Some(metrics)
    }

    /// Reads disk partition usage and `/proc/diskstats` I/O counters, honoring
    /// `/proc/filesystems` (physical filesystems + zfs only), `/proc/self/mountinfo`
    /// (for `/dev/root` and device-mapper), and a bounded timeout per mount.
    pub fn read_disks(&self) -> Option<Vec<BasicDiskMetrics>> {
        self.read_disks_with_timeout(DEFAULT_STATFS_TIMEOUT)
    }

    /// Reads disk partition usage with an explicit per-mount `stat -f` timeout.
    pub fn read_disks_with_timeout(&self, timeout: Duration) -> Option<Vec<BasicDiskMetrics>> {
        let mounts_raw = fs::read_to_string(self.proc_root.join("mounts")).ok()?;
        let allowed_fs = fs::read_to_string(self.proc_root.join("filesystems"))
            .ok()
            .map(|c| parse_proc_filesystems(&c));
        let mounts = parse_proc_mounts_with_filesystems(&mounts_raw, allowed_fs.as_ref());
        let diskstats_raw =
            fs::read_to_string(self.proc_root.join("diskstats")).unwrap_or_default();
        let io_map = parse_proc_diskstats(&diskstats_raw);
        let io_by_dev_id = parse_proc_diskstats_by_dev_id(&diskstats_raw);
        let mountinfo_dev_ids = fs::read_to_string(self.proc_root.join("self/mountinfo"))
            .ok()
            .map(|c| parse_proc_mountinfo_dev_ids(&c))
            .unwrap_or_default();
        let mut out = Vec::new();
        for mount in mounts {
            let Some((total, free, used, percent_used, percent_free)) =
                statfs_mount_with_timeout(&mount.mountpoint, timeout)
            else {
                continue;
            };
            let mut item = BasicDiskMetrics {
                total,
                free,
                used,
                disk_path: mount.mountpoint.clone(),
                percent_used,
                percent_free,
                device: mount.device.clone(),
                fstype: mount.fstype,
                ..BasicDiskMetrics::default()
            };
            let io_opt = lookup_disk_io(&io_map, &mount.device).or_else(|| {
                mountinfo_dev_ids
                    .get(&mount.mountpoint)
                    .and_then(|dev_id| io_by_dev_id.get(dev_id))
            });
            if let Some(io) = io_opt {
                item.read_bytes = io.read_bytes;
                item.write_bytes = io.write_bytes;
                item.read_count = io.read_count;
                item.write_count = io.write_count;
                item.io_time_ms = io.io_time_ms;
            }
            out.push(item);
        }
        Some(out)
    }

    /// Reads host identity and uptime metadata.
    pub fn read_host(&self, num_processes: u64) -> HostMetrics {
        let (platform, platform_family, platform_version) =
            fs::read_to_string(self.etc_root.join("os-release"))
                .map(|c| parse_os_release(&c))
                .unwrap_or_default();
        let kernel_version = fs::read_to_string(self.proc_root.join("sys/kernel/osrelease"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let uptime_seconds = fs::read_to_string(self.proc_root.join("uptime"))
            .ok()
            .and_then(|s| parse_proc_uptime(&s))
            .unwrap_or(0);
        let boot_time = self.prev_cpu.lock().as_ref().map_or(0, |s| s.boot_time);
        let host_id = fs::read_to_string(self.etc_root.join("machine-id"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let cgroup = fs::read_to_string(self.proc_root.join("1/cgroup")).ok();
        let cpuinfo = fs::read_to_string(self.proc_root.join("cpuinfo")).ok();
        let is_real_proc = self.proc_root == Path::new("/proc");
        let dmi_product = if is_real_proc {
            fs::read_to_string("/sys/class/dmi/id/product_name").ok()
        } else {
            None
        };
        let sys_vendor = if is_real_proc {
            fs::read_to_string("/sys/class/dmi/id/sys_vendor").ok()
        } else {
            None
        };
        let has_dockerenv = is_real_proc && Path::new("/.dockerenv").exists();
        let (virtualization_system, virtualization_role) = detect_linux_virtualization(
            cgroup.as_deref(),
            dmi_product.as_deref(),
            sys_vendor.as_deref(),
            cpuinfo.as_deref(),
            has_dockerenv,
        );
        HostMetrics {
            platform,
            platform_family,
            platform_version,
            kernel_version,
            kernel_arch: std::env::consts::ARCH.to_string(),
            os: std::env::consts::OS.to_string(),
            uptime_seconds,
            boot_time,
            host_id,
            virtualization_system,
            virtualization_role,
            num_processes,
        }
    }

    /// Collects top-100 processes (sorted by `cpu_percent DESC`, `memory_bytes DESC`, `pid ASC`)
    /// plus any extra matching `watched` processes from the remainder.
    pub fn read_processes(
        &self,
        total_memory_bytes: u64,
        watched: Option<&WatchedProcesses>,
        max_reported: usize,
    ) -> (Option<Vec<ServerProcess>>, u64) {
        let Ok(entries) = fs::read_dir(&self.proc_root) else {
            return (None, 0);
        };
        let boot_time = self.prev_cpu.lock().as_ref().map_or(0, |s| s.boot_time);
        let now = Instant::now();
        let mut prev_map = self.prev_procs.lock();
        let mut next_readings = HashMap::new();
        let mut all_procs: Vec<ServerProcess> = Vec::new();
        let mut total_listed = 0u64;

        for entry in entries.flatten() {
            let fname = entry.file_name();
            let Some(name_str) = fname.to_str() else {
                continue;
            };
            if name_str.is_empty() || !name_str.bytes().all(|b| b.is_ascii_digit()) {
                continue;
            }
            let Ok(pid) = name_str.parse::<i32>() else {
                continue;
            };
            if pid <= 0 {
                continue;
            }
            total_listed += 1;
            let pid_dir = entry.path();
            let Ok(stat_raw) = fs::read_to_string(pid_dir.join("stat")) else {
                continue;
            };
            let Some(stat) = parse_proc_pid_stat(&stat_raw) else {
                continue;
            };
            let create_time_ms = i64::try_from(
                stat.start_ticks.saturating_mul(1000) / self.clock_ticks_per_sec.max(1)
                    + boot_time.saturating_mul(1000),
            )
            .unwrap_or(0);
            let cpu_seconds = (stat.user_ticks.saturating_add(stat.system_ticks)) as f64
                / (self.clock_ticks_per_sec.max(1) as f64);
            let current = ProcessCpuReading {
                create_time_ms,
                cpu_seconds,
                at: now,
            };
            let cpu_percent = prev_map
                .get(&pid)
                .filter(|prev| prev.create_time_ms == current.create_time_ms)
                .and_then(|prev| {
                    let dt = current.at.saturating_duration_since(prev.at).as_secs_f64();
                    let du = current.cpu_seconds - prev.cpu_seconds;
                    if dt > 0.0 && du >= 0.0 {
                        Some(du / dt * 100.0)
                    } else {
                        None
                    }
                })
                .unwrap_or(0.0);
            next_readings.insert(pid, current);

            let memory_bytes = stat.resident_pages.saturating_mul(self.page_size);
            let memory_percent = if total_memory_bytes > 0 {
                (100.0 * (memory_bytes as f64) / (total_memory_bytes as f64)) as f32
            } else {
                0.0
            };
            let raw_cmdline = fs::read(pid_dir.join("cmdline")).ok();
            let name = resolve_process_name(&stat.comm, raw_cmdline.as_deref());
            let cmdline = raw_cmdline
                .map(|bytes| {
                    let text = String::from_utf8_lossy(&bytes)
                        .replace('\0', " ")
                        .trim()
                        .to_string();
                    truncate_utf8_bytes(&text, MAX_PROCESS_CMDLINE_BYTES).to_string()
                })
                .unwrap_or_default();
            let username = fs::read_to_string(pid_dir.join("status"))
                .ok()
                .and_then(|s| parse_proc_status_uid(&s))
                .and_then(|uid| self.passwd_cache.get(&uid).cloned())
                .unwrap_or_default();
            all_procs.push(ServerProcess {
                pid,
                name,
                command: cmdline,
                cpu_percent,
                memory_bytes,
                memory_percent,
                status: linux_process_state_word(stat.state),
                threads: stat.threads,
                create_time_ms,
                username,
            });
        }

        *prev_map = next_readings;
        if all_procs.is_empty() {
            return (None, total_listed);
        }

        all_procs.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });

        let selected = select_top_and_watched_processes(all_procs, watched, max_reported);
        (Some(selected), total_listed)
    }

    /// Builds a complete [`ServerMonitorReport`] snapshot.
    pub fn collect_report(
        &self,
        secret_key: &str,
        agent_version: &str,
        watched: Option<&WatchedProcesses>,
    ) -> ServerMonitorReport {
        let memory_metrics = self.read_memory();
        let total_mem = memory_metrics.as_ref().map_or(0, |m| m.total);
        let cpu_metrics = self.read_cpu();
        let disk_metrics = self.read_disks();
        let network_metrics = self.read_network();
        let load_metrics = self.read_load();
        let (processes, proc_count) =
            self.read_processes(total_mem, watched, MAX_REPORTED_PROCESSES);
        let host_metrics = Some(self.read_host(proc_count));
        let watched_out = if processes.is_some() {
            watched.cloned()
        } else {
            None
        };
        ServerMonitorReport {
            secret_key: secret_key.to_string(),
            basic_infrastructure_metrics: BasicInfrastructureMetrics {
                cpu_metrics,
                memory_metrics,
                disk_metrics,
                network_metrics,
                load_metrics,
                host_metrics,
            },
            request_received_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            only_check_request_received_at: false,
            processes,
            watched_processes: watched_out,
            hostname: self.read_hostname(),
            agent_version: agent_version.to_string(),
        }
    }
}

/// Linux `/proc/<pid>/stat` `comm` is capped at `TASK_COMM_LEN - 1` (15 bytes).
/// When `comm` hits that 15-byte truncation boundary (e.g. `prometheus-node` for
/// `prometheus-node-exporter`), recover the full executable basename from
/// `/proc/<pid>/cmdline` `argv[0]` (or `argv[1]` for interpreted scripts) when
/// it starts with `comm` (`#14430` #4).
pub fn resolve_process_name(comm: &str, raw_cmdline: Option<&[u8]>) -> String {
    const LINUX_TASK_COMM_TRUNCATED_LEN: usize = 15;
    if comm.len() < LINUX_TASK_COMM_TRUNCATED_LEN {
        return comm.to_string();
    }
    let Some(bytes) = raw_cmdline else {
        return comm.to_string();
    };
    for raw_arg in bytes.split(|&b| b == 0).filter(|s| !s.is_empty()).take(2) {
        let arg = String::from_utf8_lossy(raw_arg);
        let first_word = arg.split_whitespace().next().unwrap_or_default();
        let basename = first_word.rsplit('/').next().unwrap_or(first_word);
        if basename.len() > comm.len() && basename.starts_with(comm) {
            return basename.to_string();
        }
    }
    comm.to_string()
}

/// Selects the top `max_reported` processes (already sorted by cpu desc / mem desc / pid asc)
/// and appends the first matching process from the remainder for each unmatched watched value.
pub fn select_top_and_watched_processes(
    sorted_procs: Vec<ServerProcess>,
    watched: Option<&WatchedProcesses>,
    max_reported: usize,
) -> Vec<ServerProcess> {
    if max_reported == 0 || sorted_procs.len() <= max_reported {
        return sorted_procs;
    }
    let mut iter = sorted_procs.into_iter();
    let mut top: Vec<ServerProcess> = iter.by_ref().take(max_reported).collect();
    let Some(watch) = watched else {
        return top;
    };
    let mut names: HashSet<String> = watch.names.iter().cloned().collect();
    let mut commands: HashSet<String> = watch.commands.iter().cloned().collect();
    let mut pids: HashSet<String> = watch.pids.iter().cloned().collect();

    for p in &top {
        names.remove(&p.name.trim().to_ascii_lowercase());
        commands.remove(&p.command.trim().to_ascii_lowercase());
        pids.remove(&p.pid.to_string());
    }

    for p in iter {
        if names.is_empty() && commands.is_empty() && pids.is_empty() {
            break;
        }
        let mut matched = false;
        if pids.remove(&p.pid.to_string()) {
            matched = true;
        }
        if names.remove(&p.name.trim().to_ascii_lowercase()) {
            matched = true;
        }
        if commands.remove(&p.command.trim().to_ascii_lowercase()) {
            matched = true;
        }
        if matched {
            top.push(p);
        }
    }
    top
}

// ============================================================================
// Verification, Backoff & Ingest Protocol
// ============================================================================

/// Outcome of a single secret key verification probe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyVerificationOutcome {
    /// Key accepted (HTTP 200), optionally carrying watched process filters.
    Accepted(Option<WatchedProcesses>),
    /// Key refused (permanent 4xx or refused cross-server redirect): stop trying.
    Refused(String),
    /// Transient error (network, 408, 429, 5xx): retry with doubling backoff.
    NotVerified {
        /// Diagnostic message (secret-redacted).
        reason: String,
        /// Optional `Retry-After` duration.
        retry_after: Option<Duration>,
    },
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VerifyKeyBody {
    watched_processes: Option<WatchedProcesses>,
}

/// Computes the next key-verification retry wait: doubles `5s -> 10s -> 20s -> ... -> 5m`.
pub fn next_key_verification_retry(previous: Option<Duration>) -> Duration {
    const FIRST: Duration = Duration::from_secs(5);
    const MAX: Duration = Duration::from_secs(300);
    match previous {
        None => FIRST,
        Some(prev) if prev.is_zero() => FIRST,
        Some(prev) => prev.saturating_mul(2).min(MAX),
    }
}

/// Performs one `GET <url>/server-monitor/secret-key/verify/<secret_key>` request.
pub async fn verify_secret_key_once(
    client: &Client,
    oneuptime_url: &str,
    secret_key: &str,
    agent_version: &str,
) -> KeyVerificationOutcome {
    if secret_key.trim().is_empty() {
        return KeyVerificationOutcome::Refused("secret key is empty".to_string());
    }
    let url = format!(
        "{}/server-monitor/secret-key/verify/{}",
        oneuptime_url.trim_end_matches('/'),
        secret_key
    );
    let mut req = client.get(&url);
    if !agent_version.trim().is_empty() {
        req = req.header(AGENT_VERSION_HEADER, agent_version.trim());
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let retry_after = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
                Utc::now(),
                MIN_RETRY_AFTER_SECS,
                MAX_RETRY_AFTER_SECS,
            );
            if status == StatusCode::OK {
                let watched = resp
                    .bytes()
                    .await
                    .ok()
                    .and_then(|b| serde_json::from_slice::<VerifyKeyBody>(&b).ok())
                    .and_then(|v| v.watched_processes)
                    .map(|w| normalize_watched_processes(&w));
                KeyVerificationOutcome::Accepted(watched)
            } else if status.is_server_error()
                || status == StatusCode::REQUEST_TIMEOUT
                || status == StatusCode::TOO_MANY_REQUESTS
            {
                KeyVerificationOutcome::NotVerified {
                    reason: format!("HTTP {}", status.as_u16()),
                    retry_after,
                }
            } else {
                KeyVerificationOutcome::Refused(format!("HTTP {}", status.as_u16()))
            }
        }
        Err(err) => {
            let safe_err = redact_secret(&err.to_string(), secret_key);
            if is_redirect_refused_error(&err) {
                KeyVerificationOutcome::Refused(safe_err)
            } else {
                KeyVerificationOutcome::NotVerified {
                    reason: safe_err,
                    retry_after: None,
                }
            }
        }
    }
}

/// Tracks ingest backoff state for transient (`30s -> 5m`) and client-error (`1m -> 30m`) failures.
#[derive(Debug, Default)]
pub struct IngestBackoff {
    consecutive_failures: u32,
    next_allowed: Option<DateTime<Utc>>,
}

impl IngestBackoff {
    /// Returns `true` when `now` is still inside the active backoff window.
    pub fn should_skip(&self, now: DateTime<Utc>) -> bool {
        self.next_allowed.is_some_and(|until| now < until)
    }

    /// Resets failure counter and backoff deadline after HTTP 200.
    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.next_allowed = None;
    }

    /// Records a failure (`status = None` for transport errors) and returns the computed backoff delay.
    pub fn record_failure(
        &mut self,
        status: Option<StatusCode>,
        retry_after: Option<Duration>,
        now: DateTime<Utc>,
    ) -> Duration {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        let is_client_err = status.is_some_and(|s| {
            s.is_client_error()
                && s != StatusCode::REQUEST_TIMEOUT
                && s != StatusCode::TOO_MANY_REQUESTS
        });
        let delay = if is_client_err {
            let shift = self.consecutive_failures.saturating_sub(1).min(5);
            let base = Duration::from_secs(60)
                .saturating_mul(1u32 << shift)
                .min(Duration::from_secs(1800));
            jitter_delay(base, Duration::from_secs(30), Duration::from_secs(1800))
        } else if let Some(ra) = retry_after {
            let cap = (ra / 4).min(Duration::from_secs(15));
            let jitter = if cap.as_millis() > 0 {
                Duration::from_millis(rand::thread_rng().gen_range(0..=(cap.as_millis() as u64)))
            } else {
                Duration::ZERO
            };
            (ra + jitter).min(Duration::from_secs(300))
        } else {
            let shift = self.consecutive_failures.saturating_sub(1).min(4);
            let base = Duration::from_secs(30)
                .saturating_mul(1u32 << shift)
                .min(Duration::from_secs(300));
            jitter_delay(base, Duration::from_secs(5), Duration::from_secs(300))
        };
        // Every delay above is capped at 30 minutes, well inside chrono's range.
        let chrono_dur = chrono::Duration::from_std(delay).unwrap_or(chrono::Duration::seconds(30));
        self.next_allowed = Some(now + chrono_dur);
        delay
    }
}

fn jitter_delay(base: Duration, min: Duration, max: Duration) -> Duration {
    let spread_ms = (base.as_millis() / 5) as u64;
    if spread_ms == 0 {
        return base.clamp(min, max);
    }
    let delta = rand::thread_rng().gen_range(0..=(spread_ms * 2));
    let base_ms = base.as_millis() as u64;
    Duration::from_millis(base_ms.saturating_sub(spread_ms).saturating_add(delta)).clamp(min, max)
}

/// Sends one gzipped `ServerMonitorReport` to `POST <url>/server-monitor/response/ingest/<secret_key>`.
pub async fn post_server_monitor_report(
    client: &Client,
    oneuptime_url: &str,
    report: &ServerMonitorReport,
) -> AgentResult<(StatusCode, Option<Duration>)> {
    let envelope = ServerMonitorIngestEnvelope {
        server_monitor_response: report.clone(),
    };
    let raw_json = serde_json::to_vec(&envelope)?;
    let gzipped = gzip_bytes(&raw_json)?;
    let url = format!(
        "{}/server-monitor/response/ingest/{}",
        oneuptime_url.trim_end_matches('/'),
        report.secret_key
    );
    let mut req = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("Content-Encoding", "gzip")
        .body(gzipped);
    if !report.agent_version.trim().is_empty() {
        req = req.header(AGENT_VERSION_HEADER, report.agent_version.trim());
    }
    match req.send().await {
        Ok(resp) => {
            let status = resp.status();
            let ra = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
                Utc::now(),
                MIN_RETRY_AFTER_SECS,
                MAX_RETRY_AFTER_SECS,
            );
            let _ = resp.bytes().await;
            Ok((status, ra))
        }
        Err(err) => {
            let redacted = redact_secret(&err.to_string(), &report.secret_key);
            Err(AgentError::Http(redacted))
        }
    }
}

/// Native host collector implementing [`Collector`] (`--collector=host`).
#[derive(Debug)]
pub struct HostCollector {
    report_interval: Duration,
    watched_refresh_interval: Duration,
    startup_jitter_max: Duration,
    initial_cpu_sample_delay: Duration,
    reader: LinuxMetricsReader,
}

impl Default for HostCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl HostCollector {
    /// Creates a `HostCollector` with production intervals (30s report, 5m watched refresh, 10s jitter, 1s CPU prime).
    pub fn new() -> Self {
        Self {
            report_interval: DEFAULT_HOST_REPORT_INTERVAL,
            watched_refresh_interval: DEFAULT_WATCHED_REFRESH_INTERVAL,
            startup_jitter_max: Duration::from_secs(10),
            initial_cpu_sample_delay: DEFAULT_INITIAL_CPU_SAMPLE_DELAY,
            reader: LinuxMetricsReader::default(),
        }
    }

    /// Creates a `HostCollector` with custom intervals (for tests).
    pub fn with_intervals(
        report_interval: Duration,
        watched_refresh_interval: Duration,
        startup_jitter_max: Duration,
    ) -> Self {
        Self {
            report_interval,
            watched_refresh_interval,
            startup_jitter_max,
            initial_cpu_sample_delay: Duration::ZERO,
            reader: LinuxMetricsReader::default(),
        }
    }

    fn resolve_host_config(&self, ctx: &CollectorContext) -> AgentResult<HostConfigFile> {
        let cfg_path = HostConfigFile::resolve_path(&ctx.env);
        let mut cfg = if cfg_path.exists() {
            HostConfigFile::load_from_path(&cfg_path)?
        } else {
            HostConfigFile::default()
        };
        if let Some(env_key) = ctx
            .env
            .get_non_empty("ONEUPTIME_SECRET_KEY")
            .or_else(|| ctx.env.get_non_empty("SECRET_KEY"))
        {
            cfg.secret_key = env_key;
        }
        if cfg.oneuptime_url.trim().is_empty() {
            cfg.oneuptime_url = ctx.config.oneuptime_url.clone();
        }
        if cfg.proxy_url.trim().is_empty() {
            if let Some(p) = &ctx.config.proxy_url {
                cfg.proxy_url = p.clone();
            }
        }
        cfg.validate().map_err(AgentError::Config)?;
        Ok(cfg)
    }
}

#[async_trait]
impl Collector for HostCollector {
    fn name(&self) -> &'static str {
        "host"
    }

    async fn run(
        &self,
        ctx: CollectorContext,
        mut shutdown: watch::Receiver<bool>,
    ) -> AgentResult<()> {
        let host_cfg = self.resolve_host_config(&ctx)?;
        info!(
            secret_key = %mask_secret(&host_cfg.secret_key),
            oneuptime_url = %host_cfg.oneuptime_url,
            "starting native host collector"
        );
        let proxy = if host_cfg.proxy_url.trim().is_empty() {
            None
        } else {
            Some(host_cfg.proxy_url.as_str())
        };
        let client = build_http_client(proxy, Duration::from_secs(20), true)?;

        // Verify secret key with doubling backoff 5s -> 5m until accepted, refused, or shutdown.
        let mut retry_wait: Option<Duration> = None;
        let mut watched: Option<WatchedProcesses> = loop {
            if *shutdown.borrow() {
                return Ok(());
            }
            match verify_secret_key_once(
                &client,
                &host_cfg.oneuptime_url,
                &host_cfg.secret_key,
                &ctx.config.agent_version,
            )
            .await
            {
                KeyVerificationOutcome::Accepted(w) => {
                    break w;
                }
                // The Go agent's words, which the server monitor docs'
                // troubleshooting quotes (`server-monitor.md`).
                KeyVerificationOutcome::Refused(reason) => {
                    error!(
                        reason = %reason,
                        "Secret key is invalid. If you are sure that the secret key is correct, please check the OneUptime URL ({}) and Proxy URL ({}) and try again.",
                        host_cfg.oneuptime_url,
                        host_cfg.proxy_url
                    );
                    return Err(AgentError::Config(ConfigError::InvalidValue {
                        key: "secret_key".to_string(),
                        reason: format!("Secret key is invalid: verification refused ({reason})"),
                    }));
                }
                KeyVerificationOutcome::NotVerified {
                    reason,
                    retry_after,
                } => {
                    let next = next_key_verification_retry(retry_wait);
                    retry_wait = Some(next);
                    let sleep_for = retry_after.unwrap_or_default().max(next);
                    warn!(
                        reason = %reason,
                        wait_secs = sleep_for.as_secs(),
                        "The secret key could not be verified with OneUptime yet; asking again in {}s",
                        sleep_for.as_secs()
                    );
                    tokio::select! {
                        _ = tokio::time::sleep(sleep_for) => {}
                        _ = shutdown.changed() => return Ok(()),
                    }
                }
            }
        };

        // Optional startup jitter before first report.
        if !self.startup_jitter_max.is_zero() {
            let jitter_ms =
                rand::thread_rng().gen_range(0..=(self.startup_jitter_max.as_millis() as u64));
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(jitter_ms)) => {}
                _ = shutdown.changed() => return Ok(()),
            }
        }

        // Honor HOST_PROC (and optional HOST_ETC) when configured.
        let custom_reader = ctx.env.get_non_empty("HOST_PROC").map(|host_proc| {
            let host_etc = ctx
                .env
                .get_non_empty("HOST_ETC")
                .unwrap_or_else(|| "/etc".to_string());
            LinuxMetricsReader::new(host_proc, host_etc)
        });
        let active_reader = custom_reader.as_ref().unwrap_or(&self.reader);

        // Prime initial CPU reading and sample for 1s (matching Go cpu.go:139) so the first report
        // carries a real CPU reading rather than ~0%.
        let _ = active_reader.read_cpu();
        if !self.initial_cpu_sample_delay.is_zero() {
            tokio::select! {
                _ = tokio::time::sleep(self.initial_cpu_sample_delay) => {}
                _ = shutdown.changed() => return Ok(()),
            }
        }
        let mut backoff = IngestBackoff::default();
        let mut report_tick = tokio::time::interval(self.report_interval);
        let mut watched_tick = tokio::time::interval(self.watched_refresh_interval);
        watched_tick.tick().await; // skip immediate first refresh

        loop {
            tokio::select! {
                // Stop on `true`, and also once the shutdown sender is gone.
                _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => break,
                _ = watched_tick.tick() => {
                    if let KeyVerificationOutcome::Accepted(w) = verify_secret_key_once(
                        &client,
                        &host_cfg.oneuptime_url,
                        &host_cfg.secret_key,
                        &ctx.config.agent_version,
                    ).await {
                        watched = w;
                    }
                }
                _ = report_tick.tick() => {
                    let now = Utc::now();
                    if backoff.should_skip(now) {
                        continue;
                    }
                    let report = collect_platform_report(
                        active_reader,
                        &host_cfg.secret_key,
                        &ctx.config.agent_version,
                        watched.as_ref(),
                    );
                    match post_server_monitor_report(&client, &host_cfg.oneuptime_url, &report).await {
                        Ok((StatusCode::OK, _)) => {
                            backoff.record_success();
                            ctx.health.set_last_export_error(None);
                            info!(
                                status = 200,
                                endpoint = %format!("{}/server-monitor/response/ingest/{REDACTED_PLACEHOLDER}", host_cfg.oneuptime_url),
                                "Metrics successfully pushed to OneUptime server"
                            );
                        }
                        Ok((status, ra)) => {
                            let delay = backoff.record_failure(Some(status), ra, Utc::now());
                            let msg = format!("host ingest HTTP {}", status.as_u16());
                            ctx.health.set_last_export_error(Some(msg.clone()));
                            warn!(status = status.as_u16(), backoff_secs = delay.as_secs(), "host ingest failed");
                        }
                        Err(err) => {
                            let delay = backoff.record_failure(None, None, Utc::now());
                            let msg = err.to_string();
                            ctx.health.set_last_export_error(Some(msg.clone()));
                            error!(error = %msg, backoff_secs = delay.as_secs(), "host ingest transport error");
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Collects a platform-appropriate [`ServerMonitorReport`]:
/// - Linux: uses `reader` (`/proc` & `/etc`, honoring `HOST_PROC`).
/// - FreeBSD / OpenBSD: uses native `sysctl`, `df -kP`, `ps`, `uname`, and `hostname`.
/// - macOS: uses native `sysctl`, `vm_stat`, `top`, `df -kP`, `ps`, `sw_vers`, and `hostname`.
/// - Windows: uses PowerShell CIM (`Win32_*`) queries and `COMPUTERNAME`.
#[cfg(not(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "freebsd",
    target_os = "openbsd"
)))]
pub fn collect_platform_report(
    reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    reader.collect_report(secret_key, agent_version, watched)
}

/// Collects a platform-appropriate [`ServerMonitorReport`] on FreeBSD and OpenBSD
/// using native `sysctl`, `df -kP`, `ps`, `uname`, and `hostname` (without `/proc`).
#[cfg(any(target_os = "freebsd", target_os = "openbsd"))]
pub fn collect_platform_report(
    _reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    collect_bsd_report(secret_key, agent_version, watched)
}

/// Collects a platform-appropriate [`ServerMonitorReport`]: on macOS, from
/// native `sysctl`, `vm_stat`, `top`, `df -kP`, `ps`, `sw_vers`, and
/// `hostname` (`reader`, Linux's `/proc`, is not read).
#[cfg(target_os = "macos")]
pub fn collect_platform_report(
    _reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    collect_macos_report(secret_key, agent_version, watched)
}

/// Collects a platform-appropriate [`ServerMonitorReport`]: on Windows, from
/// PowerShell CIM (`Win32_*`) queries and `COMPUTERNAME` (`reader`, Linux's
/// `/proc`, is not read).
#[cfg(target_os = "windows")]
pub fn collect_platform_report(
    _reader: &LinuxMetricsReader,
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    collect_windows_report(secret_key, agent_version, watched)
}

#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
fn run_text_cmd(program: &str, args: &[&str]) -> Option<String> {
    Command::new(program)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
}

#[cfg(any(target_os = "freebsd", target_os = "openbsd"))]
fn collect_bsd_report(
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    let hostname = run_text_cmd("hostname", &[])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let cores = run_text_cmd("sysctl", &["-n", "hw.ncpu"])
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let total_mem = run_text_cmd("sysctl", &["-n", "hw.physmem"])
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let cpu_metrics =
        run_text_cmd("sysctl", &["-n", "kern.cp_time"]).and_then(|s| parse_bsd_cp_time(&s, cores));
    let memory_metrics = if cfg!(target_os = "freebsd") {
        let sysctl_u64 = |key: &str| {
            run_text_cmd("sysctl", &["-n", key])
                .and_then(|s| s.trim().parse::<u64>().ok())
                .unwrap_or(0)
        };
        let page_size = sysctl_u64("vm.stats.vm.v_page_size")
            .max(sysctl_u64("hw.pagesize"))
            .max(4096);
        parse_freebsd_vm_memory(
            total_mem,
            page_size,
            sysctl_u64("vm.stats.vm.v_free_count"),
            sysctl_u64("vm.stats.vm.v_inactive_count"),
            sysctl_u64("vm.stats.vm.v_cache_count"),
            sysctl_u64("vm.stats.vm.v_laundry_count"),
        )
    } else {
        run_text_cmd("top", &["-b", "-d1"]).and_then(|s| parse_openbsd_top_memory(total_mem, &s))
    };
    let load_metrics =
        run_text_cmd("sysctl", &["-n", "vm.loadavg"]).and_then(|s| parse_bsd_loadavg(&s));
    let disk_metrics = run_text_cmd("df", &["-kP"]).map(|s| parse_df_posix_disks(&s));
    let all_procs = run_text_cmd("ps", &["-axo", "pid=,pcpu=,rss=,state=,user=,comm=,args="])
        .map(|s| parse_ps_processes(&s, total_mem))
        .unwrap_or_default();
    let proc_count = all_procs.len() as u64;
    let processes = if all_procs.is_empty() {
        None
    } else {
        let mut sorted = all_procs;
        sorted.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        Some(select_top_and_watched_processes(
            sorted,
            watched,
            MAX_REPORTED_PROCESSES,
        ))
    };
    let now_secs = Utc::now().timestamp().max(0) as u64;
    let (boot_time, uptime_seconds) = run_text_cmd("sysctl", &["-n", "kern.boottime"])
        .and_then(|s| parse_bsd_boottime(&s, now_secs))
        .unwrap_or((0, 0));
    let kernel_version = run_text_cmd("uname", &["-r"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let os_name = std::env::consts::OS.to_string();
    let host_metrics = Some(HostMetrics {
        platform: os_name.clone(),
        platform_family: "bsd".to_string(),
        platform_version: kernel_version.clone(),
        kernel_version,
        kernel_arch: std::env::consts::ARCH.to_string(),
        os: os_name,
        uptime_seconds,
        boot_time,
        host_id: String::new(),
        virtualization_system: String::new(),
        virtualization_role: String::new(),
        num_processes: proc_count,
    });
    let watched_out = if processes.is_some() {
        watched.cloned()
    } else {
        None
    };
    ServerMonitorReport {
        secret_key: secret_key.to_string(),
        basic_infrastructure_metrics: BasicInfrastructureMetrics {
            cpu_metrics,
            memory_metrics,
            disk_metrics,
            network_metrics: None,
            load_metrics,
            host_metrics,
        },
        request_received_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        only_check_request_received_at: false,
        processes,
        watched_processes: watched_out,
        hostname,
        agent_version: agent_version.to_string(),
    }
}

#[cfg(target_os = "macos")]
fn collect_macos_report(
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    let hostname = run_text_cmd("hostname", &[])
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string());
    let cores = run_text_cmd("sysctl", &["-n", "hw.ncpu"])
        .and_then(|s| s.trim().parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    let total_mem = run_text_cmd("sysctl", &["-n", "hw.memsize"])
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    let memory_metrics =
        run_text_cmd("vm_stat", &[]).and_then(|s| parse_macos_vm_stat(&s, total_mem));
    let cpu_metrics =
        run_text_cmd("top", &["-l", "1", "-n", "0"]).and_then(|s| parse_macos_top_cpu(&s, cores));
    let load_metrics =
        run_text_cmd("sysctl", &["-n", "vm.loadavg"]).and_then(|s| parse_macos_loadavg(&s));
    let disk_metrics = run_text_cmd("df", &["-kP"]).map(|s| parse_df_posix_disks(&s));
    let all_procs = run_text_cmd("ps", &["-axo", "pid=,pcpu=,rss=,state=,user=,comm=,args="])
        .map(|s| parse_ps_processes(&s, total_mem))
        .unwrap_or_default();
    let proc_count = all_procs.len() as u64;
    let processes = if all_procs.is_empty() {
        None
    } else {
        let mut sorted = all_procs;
        sorted.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        Some(select_top_and_watched_processes(
            sorted,
            watched,
            MAX_REPORTED_PROCESSES,
        ))
    };
    let platform_version = run_text_cmd("sw_vers", &["-productVersion"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let kernel_version = run_text_cmd("uname", &["-r"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let host_metrics = Some(HostMetrics {
        platform: "darwin".to_string(),
        platform_family: "Standalone Workstation".to_string(),
        platform_version,
        kernel_version,
        kernel_arch: std::env::consts::ARCH.to_string(),
        os: "darwin".to_string(),
        uptime_seconds: 0,
        boot_time: 0,
        host_id: String::new(),
        virtualization_system: String::new(),
        virtualization_role: String::new(),
        num_processes: proc_count,
    });
    let watched_out = if processes.is_some() {
        watched.cloned()
    } else {
        None
    };
    ServerMonitorReport {
        secret_key: secret_key.to_string(),
        basic_infrastructure_metrics: BasicInfrastructureMetrics {
            cpu_metrics,
            memory_metrics,
            disk_metrics,
            network_metrics: None,
            load_metrics,
            host_metrics,
        },
        request_received_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        only_check_request_received_at: false,
        processes,
        watched_processes: watched_out,
        hostname,
        agent_version: agent_version.to_string(),
    }
}

#[cfg(target_os = "windows")]
fn collect_windows_report(
    secret_key: &str,
    agent_version: &str,
    watched: Option<&WatchedProcesses>,
) -> ServerMonitorReport {
    const PS_SCRIPT: &str = r#"
$os = Get-CimInstance Win32_OperatingSystem
$cpu = Get-CimInstance Win32_Processor
$cores = ($cpu | Measure-Object -Property NumberOfLogicalProcessors -Sum).Sum
$load = ($cpu | Measure-Object -Property LoadPercentage -Average).Average
$disks = Get-CimInstance Win32_LogicalDisk -Filter "DriveType=3" | ForEach-Object { @{ diskPath = $_.DeviceID; total = [uint64]$_.Size; free = [uint64]$_.FreeSpace; fstype = $_.FileSystem } }
$procs = Get-Process | Select-Object -First 200 | ForEach-Object { @{ pid = [int]$_.Id; name = $_.ProcessName; command = $_.ProcessName; memoryBytes = [uint64]$_.WorkingSet64; threads = [int]$_.Threads.Count; cpuPercent = 0.0 } }
$uptime = [uint64]((Get-Date) - $os.LastBootUpTime).TotalSeconds
@{
  hostname = $env:COMPUTERNAME
  platform = "windows"
  platformVersion = $os.Version
  kernelVersion = $os.BuildNumber
  uptimeSeconds = $uptime
  cpu = @{ percentUsed = [double]$load; cores = [int]$cores }
  memory = @{ total = ([uint64]$os.TotalVisibleMemorySize * 1024); free = ([uint64]$os.FreePhysicalMemory * 1024) }
  disks = @($disks)
  processes = @($procs)
} | ConvertTo-Json -Depth 4 -Compress
"#;
    let parsed = Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", PS_SCRIPT])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| parse_windows_cim_snapshot(&s));
    let (hostname, metrics, all_procs) = parsed.unwrap_or_else(|| {
        let host = std::env::var("COMPUTERNAME")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "unknown".to_string());
        (host, BasicInfrastructureMetrics::default(), Vec::new())
    });
    let processes = if all_procs.is_empty() {
        None
    } else {
        let mut sorted = all_procs;
        sorted.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        Some(select_top_and_watched_processes(
            sorted,
            watched,
            MAX_REPORTED_PROCESSES,
        ))
    };
    let watched_out = if processes.is_some() {
        watched.cloned()
    } else {
        None
    };
    ServerMonitorReport {
        secret_key: secret_key.to_string(),
        basic_infrastructure_metrics: metrics,
        request_received_at: Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
        only_check_request_received_at: false,
        processes,
        watched_processes: watched_out,
        hostname,
        agent_version: agent_version.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AgentRuntimeConfig, CollectorKind};
    use crate::health::HealthState;
    use crate::otlp::{OtlpExporter, OtlpExporterConfig};
    use crate::test_support::{joined, LogCapture};
    use axum::body::Bytes;
    use axum::extract::State;
    use axum::http::HeaderMap;
    use axum::routing::{get, post};
    use axum::Router;
    use flate2::read::GzDecoder;
    use ou_config::EnvSource;
    use serde_json::Value;
    use std::future::IntoFuture;
    use std::io::Read;
    use std::path::Path;
    use std::sync::Arc;
    use tempfile::tempdir;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// Serves `app` on an ephemeral local port and returns its base URL.
    async fn serve(app: Router) -> std::io::Result<String> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{addr}"))
    }

    /// Decodes a gzip-compressed JSON request body (`Null` when it is not one).
    fn gunzip_json(body: &[u8]) -> Value {
        let mut raw = Vec::new();
        let _ = GzDecoder::new(body).read_to_end(&mut raw);
        serde_json::from_slice(&raw).unwrap_or_default()
    }

    /// Polls `done` every 10 ms until it holds, for at most 10 s.
    async fn wait_until(done: impl Fn() -> bool) -> Result<(), tokio::time::error::Elapsed> {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !done() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
    }

    /// What the fake server-monitor API saw.
    #[derive(Default)]
    struct FakeServerMonitor {
        verify_versions: Vec<Option<String>>,
        reports: Vec<Value>,
        report_versions: Vec<Option<String>>,
    }

    type SharedFake = Arc<Mutex<FakeServerMonitor>>;

    fn agent_version_of(headers: &HeaderMap) -> Option<String> {
        headers
            .get(AGENT_VERSION_HEADER)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    }

    /// A server-monitor API that knows only `valid-key`: verification answers
    /// `verify_status` (watching `systemd`, `Retry-After: 15`), ingest answers
    /// `ingest_status` (`Retry-After: 7`). Other keys get 404.
    async fn start_server_monitor(
        verify_status: StatusCode,
        ingest_status: StatusCode,
    ) -> Result<(String, SharedFake), Box<dyn std::error::Error>> {
        let state = SharedFake::default();
        let app = Router::new()
            .route(
                "/server-monitor/secret-key/verify/valid-key",
                get(
                    move |State(st): State<SharedFake>, headers: HeaderMap| async move {
                        st.lock().verify_versions.push(agent_version_of(&headers));
                        (
                            verify_status,
                            [("retry-after", "15")],
                            r#"{"watchedProcesses":{"names":["systemd"],"commands":[],"pids":[]}}"#,
                        )
                    },
                ),
            )
            .route(
                "/server-monitor/response/ingest/valid-key",
                post(
                    move |State(st): State<SharedFake>, headers: HeaderMap, body: Bytes| async move {
                        let mut seen = st.lock();
                        seen.report_versions.push(agent_version_of(&headers));
                        seen.reports.push(gunzip_json(&body));
                        (ingest_status, [("retry-after", "7")])
                    },
                ),
            )
            .with_state(Arc::clone(&state));
        Ok((serve(app).await?, state))
    }

    fn host_ctx(env: EnvSource) -> Result<CollectorContext, Box<dyn std::error::Error>> {
        let config = AgentRuntimeConfig::from_env(vec![CollectorKind::Host], &env)?;
        Ok(CollectorContext {
            config: Arc::new(config),
            env: Arc::new(env),
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
                "http://127.0.0.1:1",
                "tok",
            ))?),
            health: Arc::new(HealthState::new("test")),
            http: build_http_client(None, Duration::from_secs(5), true)?,
        })
    }

    #[test]
    fn proc_parsers_match_linux_formats_and_virtual_interface_filters() -> Result<(), &'static str>
    {
        assert!(is_virtual_interface("lo"));
        assert!(is_virtual_interface("lo0"));
        assert!(is_virtual_interface("cbr0"));
        assert!(is_virtual_interface("0123456789abcde"));
        assert!(is_virtual_interface("veth1234"));
        assert!(is_virtual_interface("docker0"));
        assert!(is_virtual_interface("br-abc"));
        assert!(is_virtual_interface("podman0"));
        assert!(is_virtual_interface("cali1234"));
        assert!(is_virtual_interface("cilium_host"));
        assert!(is_virtual_interface("virbr0"));
        assert!(!is_virtual_interface("eth0"));
        assert!(!is_virtual_interface("ens3"));
        assert!(!is_virtual_interface("enp0s3"));

        assert!(is_always_full_filesystem("squashfs"));
        assert!(is_always_full_filesystem("iso9660"));
        assert!(is_always_full_filesystem("procfs"));
        assert!(!is_always_full_filesystem("ext4"));

        let stat1 = "cpu  100 10 50 800 20 5 10 5\ncpu0 50 5 25 400 10 2 5 3\ncpu1 50 5 25 400 10 3 5 2\nbtime 1700000000\n";
        let stat2 = "cpu  150 10 70 850 30 5 10 5\ncpu0 80 5 35 420 15 2 5 3\ncpu1 70 5 35 430 15 3 5 2\nbtime 1700000000\n";
        let p = parse_proc_stat_system(stat1).ok_or("first /proc/stat parses")?;
        let c = parse_proc_stat_system(stat2).ok_or("second /proc/stat parses")?;
        assert_eq!(c.boot_time, 1_700_000_000);
        let cpu = compute_cpu_metrics(&p, &c);
        assert_eq!(cpu.cores, 2);
        assert!(cpu.percent_used > 40.0 && cpu.percent_used < 60.0);
        assert_eq!(cpu.per_core_percent.len(), 2);

        let mem_raw = "MemTotal: 1000000 kB\nMemFree: 200000 kB\nMemAvailable: 400000 kB\nBuffers: 50000 kB\nCached: 150000 kB\nSwapTotal: 500000 kB\nSwapFree: 400000 kB\n";
        let m = parse_proc_meminfo(mem_raw).ok_or("meminfo parses")?;
        assert_eq!(m.total, 1_000_000 * 1024);
        assert_eq!(m.used, 600_000 * 1024);
        assert!((m.percent_used - 60.0).abs() < 0.01);
        assert!((m.swap_percent_used - 20.0).abs() < 0.01);

        let load = parse_proc_loadavg("1.25 0.90 0.55 2/412 12345");
        assert_eq!(
            load,
            Some(LoadMetrics {
                load1: 1.25,
                load5: 0.90,
                load15: 0.55
            })
        );
        assert_eq!(parse_proc_uptime("12345.67 999.12"), Some(12345));

        let net_dev = "Inter-|   Receive\n face |bytes packets errs drop fifo frame compressed multicast|bytes packets errs drop fifo colls carrier compressed\n  lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0\n  veth99: 200 2 0 0 0 0 0 0 200 2 0 0 0 0 0 0\n  eth0: 1000 10 1 2 0 0 0 0 2000 20 3 4 0 0 0 0\n";
        let net = parse_proc_net_dev(net_dev);
        assert_eq!(net.interfaces.len(), 1);
        assert_eq!(net.interfaces[0].interface_name, "eth0");
        assert_eq!(net.total_bytes_received, 1000);
        assert_eq!(net.total_bytes_sent, 2000);

        let sockstat =
            "sockets: used 120\nTCP: inuse 15 orphan 0 tw 2 alloc 20 mem 3\nUDP: inuse 4 mem 1\n";
        let sockstat6 = "TCP6: inuse 3\nUDP6: inuse 2\n";
        let snmp = "Tcp: RtoAlgorithm RtoMin CurrEstab PassiveOpens\nTcp: 1 200 11 5\n";
        assert_eq!(
            parse_proc_socket_counts(sockstat, sockstat6, snmp),
            Some((24, 11))
        );

        let mounts = "/dev/sda1 / ext4 rw 0 0\n/dev/loop0 /snap/core squashfs ro 0 0\nproc /proc proc rw 0 0\n";
        let parsed_mounts = parse_proc_mounts(mounts);
        assert_eq!(parsed_mounts.len(), 1);
        assert_eq!(parsed_mounts[0].mountpoint, "/");

        let diskstats = "   8 1 sda1 100 0 200 10 50 0 400 20 0 300 30\n";
        let dmap = parse_proc_diskstats(diskstats);
        let d = lookup_disk_io(&dmap, "/dev/sda1").ok_or("sda1 has counters")?;
        assert_eq!(d.read_count, 100);
        assert_eq!(d.read_bytes, 200 * 512);
        assert_eq!(d.write_bytes, 400 * 512);
        assert_eq!(d.io_time_ms, 300);

        let (total, free, used, pu, pf) =
            parse_statfs_line("4096 1000 400 300").ok_or("statfs line parses")?;
        assert_eq!(total, 4096 * 1000);
        assert_eq!(free, 4096 * 300);
        assert_eq!(used, 4096 * 600);
        assert!((pu - (600.0 / 900.0 * 100.0)).abs() < 0.01);
        assert!((pu + pf - 100.0).abs() < 0.01);

        // Process stat with spaces & parens in comm
        let ps = parse_proc_pid_stat(
            "42 (my (app) worker) S 1 42 42 0 -1 4194304 10 0 0 0 120 30 0 0 20 0 4 0 500 10000 250 18446744073709551615",
        )
        .ok_or("pid stat parses")?;
        assert_eq!(ps.comm, "my (app) worker");
        assert_eq!(ps.user_ticks, 120);
        assert_eq!(ps.system_ticks, 30);
        assert_eq!(ps.threads, 4);
        assert_eq!(ps.start_ticks, 500);
        assert_eq!(ps.resident_pages, 250);
        assert_eq!(
            parse_proc_status_uid("Name:\tapp\nUid:\t1000\t1000\t1000\t1000\n"),
            Some(1000)
        );
        assert_eq!(
            parse_etc_passwd(
                "root:x:0:0:root:/root:/bin/bash\nubuntu:x:1000:1000::/home/ubuntu:/bin/bash\n"
            )
            .get(&1000)
            .map(String::as_str),
            Some("ubuntu")
        );
        assert_eq!(
            parse_os_release("ID=ubuntu\nID_LIKE=debian\nVERSION_ID=\"24.04\"\n"),
            (
                "ubuntu".to_string(),
                "debian".to_string(),
                "24.04".to_string()
            )
        );
        assert_eq!(truncate_utf8_bytes("hello🚀world", 7), "hello");
        Ok(())
    }

    #[test]
    fn watched_processes_normalization_and_selection_cap_work() {
        let mut names = vec![" Nginx ".to_string(), "nginx".to_string(), "".to_string()];
        names.push("x".repeat(MAX_WATCHED_VALUE_BYTES + 1));
        for i in 0..60 {
            names.push(format!("svc-{i}"));
        }
        let norm = normalize_watched_processes(&WatchedProcesses {
            names,
            commands: vec![" /usr/bin/redis-server ".to_string()],
            pids: vec!["999".to_string()],
        });
        assert_eq!(norm.names.len(), MAX_WATCHED_VALUES_PER_KIND);
        assert_eq!(norm.names[0], "nginx");

        let procs: Vec<ServerProcess> = (1..=5)
            .map(|pid| ServerProcess {
                pid,
                name: format!("p{pid}"),
                command: format!("/bin/p{pid}"),
                cpu_percent: (10 - pid) as f64,
                ..ServerProcess::default()
            })
            .collect();
        let watch = WatchedProcesses {
            names: vec!["p5".to_string()],
            commands: vec!["/bin/p4".to_string()],
            pids: vec!["1".to_string()],
        };
        let picked = select_top_and_watched_processes(procs, Some(&watch), 2);
        assert_eq!(picked.len(), 4);
        assert_eq!(picked[0].pid, 1);
        assert_eq!(picked[1].pid, 2);
        assert_eq!(picked[2].pid, 4);
        assert_eq!(picked[3].pid, 5);
    }

    #[test]
    fn backoff_and_key_retry_schedules_are_bounded() {
        assert_eq!(next_key_verification_retry(None), Duration::from_secs(5));
        assert_eq!(
            next_key_verification_retry(Some(Duration::from_secs(5))),
            Duration::from_secs(10)
        );
        assert_eq!(
            next_key_verification_retry(Some(Duration::from_secs(200))),
            Duration::from_secs(300)
        );

        let now = Utc::now();
        let mut b = IngestBackoff::default();
        assert!(!b.should_skip(now));
        let d_transient = b.record_failure(
            Some(StatusCode::TOO_MANY_REQUESTS),
            Some(Duration::from_secs(12)),
            now,
        );
        assert!(d_transient >= Duration::from_secs(12) && d_transient <= Duration::from_secs(300));
        assert!(b.should_skip(now + chrono::Duration::seconds(1)));

        let d_client = b.record_failure(Some(StatusCode::UNAUTHORIZED), None, now);
        assert!(d_client >= Duration::from_secs(30) && d_client <= Duration::from_secs(1800));
        b.record_success();
        assert!(!b.should_skip(now));
    }

    #[tokio::test]
    async fn host_collector_verifies_key_and_ships_gzipped_report() -> TestResult {
        let (base_url, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;

        // An unknown key is refused immediately.
        let client = build_http_client(None, Duration::from_secs(5), true)?;
        let refused = verify_secret_key_once(&client, &base_url, "bad-key", "18.7.0").await;
        assert_eq!(
            refused,
            KeyVerificationOutcome::Refused("HTTP 404".to_string())
        );

        // Valid HostCollector run against mock server using temp config.json.
        let dir = tempdir()?;
        let cfg_path = dir.path().join("config.json");
        HostConfigFile {
            secret_key: "valid-key".to_string(),
            oneuptime_url: base_url.clone(),
            ..HostConfigFile::default()
        }
        .save_to_path(&cfg_path)?;

        let ctx = host_ctx(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                cfg_path.to_string_lossy().as_ref(),
            ),
            ("ONEUPTIME_URL", base_url.as_str()),
        ]))?;
        let agent_version = ctx.config.agent_version.clone();
        let collector = HostCollector::with_intervals(
            Duration::from_millis(50),
            Duration::from_secs(60),
            Duration::ZERO,
        );
        let (tx, rx) = watch::channel(false);
        let handle = tokio::spawn(async move { collector.run(ctx, rx).await });
        wait_until(|| !state.lock().reports.is_empty()).await?;
        tx.send(true)?;
        joined(handle).await??;

        let seen = state.lock();
        assert_eq!(seen.verify_versions, vec![Some(agent_version.clone())]);
        assert_eq!(seen.report_versions[0], Some(agent_version));
        let envelope: ServerMonitorIngestEnvelope =
            serde_json::from_value(seen.reports[0].clone())?;
        let first = &envelope.server_monitor_response;
        assert_eq!(first.secret_key, "valid-key");
        assert!(!first.only_check_request_received_at);
        assert!(!first.hostname.is_empty());
        assert!(first.basic_infrastructure_metrics.cpu_metrics.is_some());
        assert!(first.basic_infrastructure_metrics.memory_metrics.is_some());
        assert!(first.basic_infrastructure_metrics.load_metrics.is_some());
        // The watched filters from verification ride along with the processes.
        assert_eq!(
            first.watched_processes.as_ref().map(|w| w.names.clone()),
            Some(vec!["systemd".to_string()])
        );
        Ok(())
    }

    #[tokio::test]
    async fn host_verify_outcomes_backoff_errors_and_env_config_resolution(
    ) -> Result<(), Box<dyn std::error::Error>> {
        use axum::response::Redirect;

        assert_eq!(HostCollector::default().name(), "host");

        // IngestBackoff with Retry-After, client error, transient, and zero base jitter
        let mut backoff = IngestBackoff::default();
        let now = Utc::now();
        let d_ra = backoff.record_failure(
            Some(StatusCode::TOO_MANY_REQUESTS),
            Some(Duration::from_secs(10)),
            now,
        );
        assert!(d_ra >= Duration::from_secs(10));
        assert!(backoff.should_skip(now + chrono::Duration::seconds(1)));
        let d_zero_ra = backoff.record_failure(
            Some(StatusCode::TOO_MANY_REQUESTS),
            Some(Duration::ZERO),
            now,
        );
        assert_eq!(d_zero_ra, Duration::ZERO);
        let d_500 = backoff.record_failure(Some(StatusCode::INTERNAL_SERVER_ERROR), None, now);
        assert!(d_500 >= Duration::from_secs(5));
        let d_400 = backoff.record_failure(Some(StatusCode::BAD_REQUEST), None, now);
        assert!(d_400 >= Duration::from_secs(30));
        backoff.record_success();
        assert!(!backoff.should_skip(now));
        assert_eq!(
            jitter_delay(
                Duration::ZERO,
                Duration::from_secs(1),
                Duration::from_secs(5)
            ),
            Duration::from_secs(1)
        );

        // verify_secret_key outcomes: empty key, 503 NotVerified, 403 Refused, cross-server redirect Refused, transport NotVerified
        let app = Router::new()
            .route(
                "/server-monitor/secret-key/verify/transient-key",
                get(|| async {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("retry-after", "15")],
                        "busy",
                    )
                }),
            )
            .route(
                "/server-monitor/secret-key/verify/bad-key",
                get(|| async { StatusCode::FORBIDDEN }),
            )
            .route(
                "/server-monitor/secret-key/verify/redir-key",
                get(|| async { Redirect::temporary("http://other.invalid/steal") }),
            );
        let base = serve(app).await?;
        let client = build_http_client(None, Duration::from_secs(5), true)?;

        assert!(matches!(
            verify_secret_key_once(&client, &base, "   ", "").await,
            KeyVerificationOutcome::Refused(_)
        ));
        assert!(matches!(
            verify_secret_key_once(&client, &base, "transient-key", "1.0").await,
            KeyVerificationOutcome::NotVerified {
                retry_after: Some(_),
                ..
            }
        ));
        assert!(matches!(
            verify_secret_key_once(&client, &base, "bad-key", "1.0").await,
            KeyVerificationOutcome::Refused(_)
        ));
        assert!(matches!(
            verify_secret_key_once(&client, &base, "redir-key", "1.0").await,
            KeyVerificationOutcome::Refused(_)
        ));
        assert!(matches!(
            verify_secret_key_once(&client, "http://127.0.0.1:1", "net-key", "1.0").await,
            KeyVerificationOutcome::NotVerified { .. }
        ));

        // post_server_monitor_report transport error redacts secret key
        let report = ServerMonitorReport {
            secret_key: "top-secret-xyz".to_string(),
            request_received_at: Utc::now().to_rfc3339(),
            only_check_request_received_at: false,
            hostname: "h".to_string(),
            agent_version: "1.0".to_string(),
            basic_infrastructure_metrics: BasicInfrastructureMetrics::default(),
            processes: None,
            watched_processes: None,
        };
        let post_err = post_server_monitor_report(&client, "http://127.0.0.1:1", &report)
            .await
            .err()
            .ok_or("nothing listens on port 1")?;
        assert!(!post_err.to_string().contains("top-secret-xyz"));

        // HostCollector env-var resolution (ONEUPTIME_SECRET_KEY + HTTPS_PROXY) & refused key exits with error
        let tmp = tempfile::tempdir()?;
        let missing_cfg = tmp.path().join("no-config.json");
        let mut env = EnvSource::new();
        env.set("ONEUPTIME_AGENT_CONFIG_PATH", missing_cfg.to_string_lossy());
        env.set("ONEUPTIME_SECRET_KEY", "bad-key");
        env.set("ONEUPTIME_URL", &base);
        let env = Arc::new(env);
        let rt_cfg = Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::Host],
            &env,
        )?);
        let ctx = CollectorContext {
            config: rt_cfg,
            env,
            otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(&base, "tok"))?),
            health: Arc::new(HealthState::new("test")),
            http: client,
        };
        let (_tx, rx) = watch::channel(false);
        let col = HostCollector::with_intervals(
            Duration::from_millis(20),
            Duration::from_secs(60),
            Duration::ZERO,
        );
        assert!(col.run(ctx, rx).await.is_err());

        // Exercise /proc parser fallback & malformed-line paths
        assert!(parse_proc_stat_system("not-cpu\ncpu bad\n").is_none());
        let s1 = ProcStatSnapshot {
            total: CpuTimesSample {
                user: 10,
                nice: 0,
                system: 5,
                idle: 85,
                iowait: 0,
                irq: 0,
                softirq: 0,
                steal: 0,
            },
            per_core: vec![CpuTimesSample {
                user: 5,
                nice: 0,
                system: 5,
                idle: 90,
                iowait: 0,
                irq: 0,
                softirq: 0,
                steal: 0,
            }],
            boot_time: 0,
        };
        let cpu_same = compute_cpu_metrics(&s1, &s1);
        assert_eq!(cpu_same.per_core_percent, vec![0.0]);
        assert!(parse_proc_meminfo("MemTotal: 0 kB\n").is_none());
        let mem_no_avail = parse_proc_meminfo(
            "MemTotal: 1000 kB\nMemFree: 200 kB\nBuffers: 100 kB\nCached: 300 kB\n",
        )
        .ok_or("meminfo without MemAvailable parses")?;
        assert_eq!(mem_no_avail.free, 200 * 1024);
        assert_eq!(mem_no_avail.available, 600 * 1024);
        assert_eq!(mem_no_avail.used, 400 * 1024);
        assert!(parse_proc_loadavg("bad").is_none());
        assert!(parse_proc_uptime("bad").is_none());
        assert!(parse_proc_socket_counts("garbage\n", "", "Ip: Foo\nIp: 1\n").is_none());
        assert!(parse_proc_diskstats("too short\n").is_empty());
        assert!(parse_proc_mounts("short\n/dev/loop0 /snap squashfs ro 0 0\n").is_empty());
        Ok(())
    }

    #[test]
    fn proc_stat_skips_blank_lines_and_an_unparsable_btime() -> Result<(), &'static str> {
        let snap =
            parse_proc_stat_system("\ncpu 1 2 3 4\nbtime soon\n").ok_or("cpu line parses")?;
        assert_eq!(snap.total.user, 1);
        assert_eq!(snap.total.idle, 4);
        assert_eq!(snap.boot_time, 0);
        Ok(())
    }

    #[test]
    fn a_core_without_a_previous_sample_reports_zero_percent() -> Result<(), &'static str> {
        let prev = parse_proc_stat_system("cpu 10 0 10 80\ncpu0 10 0 10 80\n").ok_or("prev")?;
        let curr = parse_proc_stat_system("cpu 30 0 30 140\ncpu0 20 0 20 160\ncpu1 10 0 10 0\n")
            .ok_or("curr")?;
        let cpu = compute_cpu_metrics(&prev, &curr);
        assert_eq!(cpu.cores, 2);
        assert_eq!(cpu.per_core_percent[1], 0.0);
        assert!(cpu.per_core_percent[0] > 0.0);
        Ok(())
    }

    #[test]
    fn meminfo_ignores_lines_without_a_colon_or_a_number() -> Result<(), &'static str> {
        let mem = parse_proc_meminfo("garbage\nMemTotal: 1000 kB\nHugePages_Surp: none\n")
            .ok_or("MemTotal is enough")?;
        assert_eq!(mem.total, 1000 * 1024);
        Ok(())
    }

    #[test]
    fn negative_or_infinite_uptime_is_rejected() {
        assert_eq!(parse_proc_uptime("-5.0 1.0"), None);
        assert_eq!(parse_proc_uptime("inf 1.0"), None);
    }

    #[test]
    fn net_dev_skips_lines_without_a_colon_or_with_too_few_counters() {
        let net = parse_proc_net_dev(
            "header 1\nheader 2\ngarbage\n  eth1: 1 2 3\n  eth0: 1000 10 1 2 0 0 0 0 2000 20 3 4 0 0 0 0\n",
        );
        assert_eq!(net.interfaces.len(), 1);
        assert_eq!(net.interfaces[0].interface_name, "eth0");
    }

    #[test]
    fn socket_counts_skip_other_fields_and_bad_inuse_values() {
        // TCP: `inuse` after another pair; UDP: negative; TCP6: not a number.
        let counts = parse_proc_socket_counts(
            "TCP: orphan 0 inuse 5\nUDP: inuse -1 mem 2\n",
            "TCP6: inuse x\nUDP6: inuse 2\n",
            "",
        );
        assert_eq!(counts, Some((7, 0)));
    }

    #[test]
    fn snmp_established_count_ignores_mismatched_negative_and_garbled_rows() {
        assert_eq!(
            parse_snmp_curr_estab("Tcp: CurrEstab Other\nTcp: 5\n"),
            None
        );
        assert_eq!(parse_snmp_curr_estab("Tcp: CurrEstab\nTcp: -1\n"), None);
        assert_eq!(parse_snmp_curr_estab("Tcp: CurrEstab\nTcp: many\n"), None);
        assert_eq!(parse_snmp_curr_estab("Tcp: CurrEstab\nTcp: 4\n"), Some(4));
    }

    #[test]
    fn disk_io_lookup_tries_exact_trimmed_and_basename_keys() {
        let counters = parse_proc_diskstats(
            "8 1 sda1 1 0 2 0 3 0 4 0 0 5 0\n253 0 dm-0 6 0 7 0 8 0 9 0 0 10 0\n",
        );
        assert_eq!(
            lookup_disk_io(&counters, "sda1").map(|io| io.read_count),
            Some(1)
        );
        assert_eq!(
            lookup_disk_io(&counters, "sda1/").map(|io| io.read_count),
            Some(1)
        );
        assert_eq!(
            lookup_disk_io(&counters, "C:\\dev\\dm-0").map(|io| io.read_count),
            Some(6)
        );
        assert_eq!(lookup_disk_io(&counters, "nvme0n1"), None);
    }

    #[test]
    fn statfs_needs_four_numbers_and_an_empty_fs_has_no_percentages() {
        assert_eq!(parse_statfs_line("4096 10"), None);
        assert_eq!(parse_statfs_line("4096 0 0 0"), Some((0, 0, 0, 0.0, 0.0)));
    }

    #[test]
    fn pid_stat_rejects_misordered_parens_and_short_lines() {
        assert_eq!(parse_proc_pid_stat("1 )x( S 1"), None);
        assert_eq!(parse_proc_pid_stat("1 (app) S 1 2 3"), None);
    }

    #[test]
    fn status_without_a_uid_line_has_no_uid() {
        assert_eq!(parse_proc_status_uid("Name:\tapp\nGid:\t5\n"), None);
    }

    #[test]
    fn passwd_skips_short_and_non_numeric_entries() {
        let users = parse_etc_passwd("broken\nbad:x:notnum:0\nok:x:5:5::/:/bin/sh\n");
        assert_eq!(users.len(), 1);
        assert_eq!(users.get(&5).map(String::as_str), Some("ok"));
    }

    #[test]
    fn os_release_ignores_lines_without_an_equals_sign() {
        assert_eq!(
            parse_os_release("# a comment\nID=alpine\n"),
            ("alpine".to_string(), "alpine".to_string(), String::new())
        );
    }

    /// A `/proc/<pid>/stat` line for `app` with the given CPU ticks (start tick 500, 250 pages).
    fn pid_stat(pid: i32, user_ticks: u64) -> String {
        format!("{pid} (app) S 1 {pid} {pid} 0 -1 4194304 10 0 0 0 {user_ticks} 30 0 0 20 0 4 0 500 10000 250 0")
    }

    /// Writes a fixture file, creating its directory first.
    fn write_file(path: &Path, content: &str) -> std::io::Result<()> {
        path.parent().map_or(Ok(()), fs::create_dir_all)?;
        fs::write(path, content)
    }

    #[test]
    fn reader_without_a_hostname_file_reports_unknown() -> TestResult {
        let root = tempdir()?;
        let reader = LinuxMetricsReader::new(root.path(), root.path());
        assert_eq!(reader.read_hostname(), "unknown");
        Ok(())
    }

    #[test]
    fn connection_counts_stay_zero_without_usable_sockstat() -> TestResult {
        let net_dev = "h1\nh2\n  eth0: 1 2 0 0 0 0 0 0 3 4 0 0 0 0 0 0\n";
        let missing = tempdir()?;
        write_file(&missing.path().join("net/dev"), net_dev)?;
        let empty = tempdir()?;
        write_file(&empty.path().join("net/dev"), net_dev)?;
        write_file(&empty.path().join("net/sockstat"), "sockets: used 3\n")?;
        for root in [missing.path(), empty.path()] {
            let net = LinuxMetricsReader::new(root, root)
                .read_network()
                .ok_or("net/dev is readable")?;
            assert_eq!(net.interfaces.len(), 1);
            assert_eq!((net.connections_total, net.connections_established), (0, 0));
        }
        Ok(())
    }

    #[test]
    fn disks_whose_mountpoint_cannot_be_inspected_are_skipped() -> TestResult {
        let root = tempdir()?;
        write_file(
            &root.path().join("mounts"),
            "/dev/sdz9 /nonexistent-ou-agent-mount ext4 rw 0 0\n/dev/root / ext4 rw 0 0\n",
        )?;
        let disks = LinuxMetricsReader::new(root.path(), root.path())
            .read_disks()
            .ok_or("mounts is readable")?;
        let paths: Vec<&str> = disks.iter().map(|d| d.disk_path.as_str()).collect();
        assert_eq!(paths, vec!["/"]);
        Ok(())
    }

    #[test]
    fn processes_of_an_unreadable_proc_root_are_unknown() -> TestResult {
        let root = tempdir()?;
        let reader = LinuxMetricsReader::new(root.path().join("missing"), root.path());
        assert_eq!(reader.read_processes(0, None, 10), (None, 0));
        Ok(())
    }

    #[test]
    fn entries_that_are_not_readable_pid_dirs_are_skipped() -> TestResult {
        use std::os::unix::ffi::OsStrExt;
        let root = tempdir()?;
        for dir in ["abc", "0", "99999999999", "12"] {
            fs::create_dir(root.path().join(dir))?;
        }
        fs::create_dir(root.path().join(std::ffi::OsStr::from_bytes(b"\xff")))?;
        write_file(&root.path().join("13/stat"), "13 (broken")?;
        write_file(&root.path().join("42/stat"), &pid_stat(42, 120))?;
        let reader = LinuxMetricsReader::new(root.path(), root.path());
        let (procs, listed) = reader.read_processes(0, None, 10);
        // 12 (no stat), 13 (bad stat) and 42 are pid dirs; only 42 is readable.
        assert_eq!(listed, 3);
        let procs = procs.ok_or("pid 42 is reported")?;
        assert_eq!(procs.len(), 1);
        assert_eq!(procs[0].pid, 42);
        assert_eq!(procs[0].memory_bytes, 250 * 4096);
        // Without a known total, memory share is reported as zero.
        assert_eq!(procs[0].memory_percent, 0.0);
        Ok(())
    }

    #[test]
    fn pid_dirs_without_readable_stats_are_counted_but_not_listed() -> TestResult {
        let root = tempdir()?;
        fs::create_dir(root.path().join("12"))?;
        let reader = LinuxMetricsReader::new(root.path(), root.path());
        assert_eq!(reader.read_processes(1 << 30, None, 10), (None, 1));
        Ok(())
    }

    #[test]
    fn cpu_percent_is_zero_when_a_process_cpu_time_goes_backwards() -> TestResult {
        let root = tempdir()?;
        let stat = root.path().join("42/stat");
        let reader = LinuxMetricsReader::new(root.path(), root.path());
        let cpu_of = |ticks: u64| -> Result<f64, Box<dyn std::error::Error>> {
            write_file(&stat, &pid_stat(42, ticks))?;
            let procs = reader.read_processes(1 << 30, None, 10).0.ok_or("pid 42")?;
            Ok(procs[0].cpu_percent)
        };
        assert_eq!(cpu_of(100)?, 0.0);
        assert!(cpu_of(200)? > 0.0);
        assert_eq!(cpu_of(150)?, 0.0);
        Ok(())
    }

    #[test]
    fn report_without_processes_omits_the_watched_filters() -> TestResult {
        let root = tempdir()?;
        let watch = WatchedProcesses {
            names: vec!["nginx".to_string()],
            ..WatchedProcesses::default()
        };
        let report = LinuxMetricsReader::new(root.path(), root.path()).collect_report(
            "k",
            "1.0",
            Some(&watch),
        );
        assert_eq!(report.processes, None);
        assert_eq!(report.watched_processes, None);
        Ok(())
    }

    fn numbered_procs(count: i32) -> Vec<ServerProcess> {
        (1..=count)
            .map(|pid| ServerProcess {
                pid,
                name: format!("p{pid}"),
                ..ServerProcess::default()
            })
            .collect()
    }

    fn pids(procs: &[ServerProcess]) -> Vec<i32> {
        procs.iter().map(|p| p.pid).collect()
    }

    #[test]
    fn selection_keeps_everything_when_uncapped_or_under_the_cap() {
        assert_eq!(
            pids(&select_top_and_watched_processes(
                numbered_procs(3),
                None,
                0
            )),
            vec![1, 2, 3]
        );
        assert_eq!(
            pids(&select_top_and_watched_processes(
                numbered_procs(3),
                None,
                3
            )),
            vec![1, 2, 3]
        );
    }

    #[test]
    fn selection_without_watched_filters_is_just_the_top() {
        assert_eq!(
            pids(&select_top_and_watched_processes(
                numbered_procs(5),
                None,
                2
            )),
            vec![1, 2]
        );
    }

    #[test]
    fn watched_pid_beyond_the_top_is_appended() {
        let watch = WatchedProcesses {
            pids: vec!["4".to_string()],
            ..WatchedProcesses::default()
        };
        assert_eq!(
            pids(&select_top_and_watched_processes(
                numbered_procs(5),
                Some(&watch),
                2
            )),
            vec![1, 2, 4]
        );
    }

    #[tokio::test]
    async fn verification_without_an_agent_version_sends_no_version_header() -> TestResult {
        let (base, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;
        let client = build_http_client(None, Duration::from_secs(5), true)?;
        let expected = WatchedProcesses {
            names: vec!["systemd".to_string()],
            ..WatchedProcesses::default()
        };
        assert_eq!(
            verify_secret_key_once(&client, &base, "valid-key", " ").await,
            KeyVerificationOutcome::Accepted(Some(expected))
        );
        assert_eq!(state.lock().verify_versions, vec![None]);
        Ok(())
    }

    #[tokio::test]
    async fn report_without_an_agent_version_is_posted_and_retry_after_is_returned() -> TestResult {
        let (base, state) =
            start_server_monitor(StatusCode::OK, StatusCode::TOO_MANY_REQUESTS).await?;
        let client = build_http_client(None, Duration::from_secs(5), true)?;
        let report = ServerMonitorReport {
            secret_key: "valid-key".to_string(),
            request_received_at: Utc::now().to_rfc3339(),
            only_check_request_received_at: false,
            hostname: "h".to_string(),
            agent_version: String::new(),
            basic_infrastructure_metrics: BasicInfrastructureMetrics::default(),
            processes: None,
            watched_processes: None,
        };
        let outcome = post_server_monitor_report(&client, &base, &report).await?;
        assert_eq!(
            outcome,
            (StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(7)))
        );
        let seen = state.lock();
        assert_eq!(seen.report_versions, vec![None]);
        assert_eq!(seen.reports[0]["serverMonitorResponse"]["hostname"], "h");
        Ok(())
    }

    #[test]
    fn host_config_falls_back_to_the_runtime_proxy() -> TestResult {
        let dir = tempdir()?;
        let missing = dir.path().join("config.json");
        let ctx = host_ctx(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                missing.to_string_lossy().as_ref(),
            ),
            ("ONEUPTIME_SECRET_KEY", "k"),
            ("HTTPS_PROXY", "http://proxy.local:3128"),
        ]))?;
        let cfg = HostCollector::new().resolve_host_config(&ctx)?;
        assert_eq!(cfg.proxy_url, "http://proxy.local:3128");
        assert_eq!(cfg.secret_key, "k");
        Ok(())
    }

    #[test]
    fn host_config_file_proxy_wins_over_the_runtime_proxy() -> TestResult {
        let dir = tempdir()?;
        let path = dir.path().join("config.json");
        HostConfigFile {
            secret_key: "k".to_string(),
            oneuptime_url: "https://oneuptime.example".to_string(),
            proxy_url: "http://file-proxy:8080".to_string(),
            ..HostConfigFile::default()
        }
        .save_to_path(&path)?;
        let ctx = host_ctx(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                path.to_string_lossy().as_ref(),
            ),
            ("HTTPS_PROXY", "http://proxy.local:3128"),
        ]))?;
        let cfg = HostCollector::new().resolve_host_config(&ctx)?;
        assert_eq!(cfg.proxy_url, "http://file-proxy:8080");
        Ok(())
    }

    #[tokio::test]
    async fn transient_verification_failure_honors_retry_after_and_stops_on_shutdown() -> TestResult
    {
        let logs = LogCapture::start()?;
        let (base, state) =
            start_server_monitor(StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK).await?;
        let ctx = host_ctx(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                "/nonexistent/ou-agent/config.json",
            ),
            ("ONEUPTIME_SECRET_KEY", "valid-key"),
            ("ONEUPTIME_URL", base.as_str()),
        ]))?;
        let (tx, rx) = watch::channel(false);
        let run = tokio::spawn(async move { HostCollector::new().run(ctx, rx).await });
        wait_until(|| {
            logs.text().is_ok_and(|text| {
                text.contains("The secret key could not be verified with OneUptime yet")
            })
        })
        .await?;
        tx.send(true)?;
        tokio::time::timeout(Duration::from_secs(10), run).await???;
        // Retry-After (15 s) outweighs the first 5 s backoff step.
        assert!(logs.text()?.contains("wait_secs=15"));
        assert_eq!(state.lock().verify_versions.len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn host_collector_stops_once_the_shutdown_sender_is_gone() -> TestResult {
        let (base, state) = start_server_monitor(StatusCode::OK, StatusCode::OK).await?;
        let ctx = host_ctx(EnvSource::from_pairs([
            (
                "ONEUPTIME_AGENT_CONFIG_PATH",
                "/nonexistent/ou-agent/config.json",
            ),
            ("ONEUPTIME_SECRET_KEY", "valid-key"),
            ("ONEUPTIME_URL", base.as_str()),
        ]))?;
        let collector = HostCollector::with_intervals(
            Duration::from_millis(50),
            Duration::from_secs(60),
            Duration::ZERO,
        );
        let (tx, rx) = watch::channel(false);
        let run = tokio::spawn(async move { collector.run(ctx, rx).await });
        wait_until(|| !state.lock().reports.is_empty()).await?;
        drop(tx);
        tokio::time::timeout(Duration::from_secs(10), run).await???;
        Ok(())
    }

    #[test]
    fn issue_14469_host_metric_semantics_and_cross_os_parsers() -> TestResult {
        // 1. Physical filesystems from /proc/filesystems + zfs exclude NFS/CIFS/FUSE.
        let proc_fs = "nodev\tsysfs\nnodev\tproc\nnodev\tnfs4\nnodev\tcifs\nnodev\tfuse\nnodev\tzfs\n\text4\n\txfs\n";
        let allowed = parse_proc_filesystems(proc_fs);
        assert!(allowed.contains("ext4"));
        assert!(allowed.contains("xfs"));
        assert!(allowed.contains("zfs"));
        assert!(!allowed.contains("nfs4"));
        assert!(!allowed.contains("cifs"));
        assert!(!allowed.contains("fuse"));
        let mounts = "\
/dev/sda1 / ext4 rw 0 0
tank/data /data zfs rw 0 0
10.0.0.5:/export /mnt/nfs nfs4 rw 0 0
//nas/share /mnt/smb cifs rw 0 0
sshfs#host:/ /mnt/ssh fuse.sshfs rw 0 0
/dev/loop0 /snap/core squashfs ro 0 0
";
        let filtered = parse_proc_mounts_with_filesystems(mounts, Some(&allowed));
        let paths: Vec<&str> = filtered.iter().map(|m| m.mountpoint.as_str()).collect();
        assert_eq!(paths, vec!["/", "/data"]);
        // Without /proc/filesystems, fallback still excludes NFS/CIFS/FUSE.
        let fallback_filtered = parse_proc_mounts(mounts);
        let fb_paths: Vec<&str> = fallback_filtered
            .iter()
            .map(|m| m.mountpoint.as_str())
            .collect();
        assert_eq!(fb_paths, vec!["/", "/data"]);

        // 2. /proc/self/mountinfo resolves /dev/root major:minor against /proc/diskstats.
        let root = tempdir()?;
        write_file(&root.path().join("filesystems"), "\text4\n")?;
        write_file(&root.path().join("mounts"), "/dev/root / ext4 rw 0 0\n")?;
        write_file(
            &root.path().join("self/mountinfo"),
            "25 1 253:0 / / rw,relatime shared:1 - ext4 /dev/root rw\n",
        )?;
        write_file(
            &root.path().join("diskstats"),
            "253 0 dm-0 42 0 100 0 19 0 200 0 0 55 0\n",
        )?;
        let disks = LinuxMetricsReader::new(root.path(), root.path())
            .read_disks()
            .ok_or("disks readable")?;
        assert_eq!(disks.len(), 1);
        assert_eq!(disks[0].read_count, 42);
        assert_eq!(disks[0].write_count, 19);
        assert_eq!(disks[0].read_bytes, 100 * 512);

        // 3. Real OS page size from /proc/self/auxv (e.g., 64 KiB ARM64 pages).
        let mut auxv = Vec::new();
        for (k, v) in [(6usize, 65536usize), (17usize, 250usize), (0usize, 0usize)] {
            auxv.extend_from_slice(&k.to_ne_bytes());
            auxv.extend_from_slice(&v.to_ne_bytes());
        }
        assert_eq!(parse_linux_auxv(&auxv), (Some(65536), Some(250)));
        fs::create_dir_all(root.path().join("self"))?;
        fs::write(root.path().join("self/auxv"), &auxv)?;
        write_file(&root.path().join("42/stat"), &pid_stat(42, 100))?;
        let arm_reader = LinuxMetricsReader::new(root.path(), root.path());
        assert_eq!(arm_reader.page_size(), 65536);
        assert_eq!(arm_reader.clock_ticks_per_sec(), 250);
        let (arm_procs, _) = arm_reader.read_processes(1 << 34, None, 10);
        let p42 = &arm_procs.ok_or("pid 42")?[0];
        assert_eq!(p42.memory_bytes, 250 * 65536);
        // 4. Process status reports words, not single letters.
        assert_eq!(p42.status, "sleep");
        assert_eq!(linux_process_state_word('R'), "running");
        assert_eq!(linux_process_state_word('D'), "wait");
        assert_eq!(linux_process_state_word('Z'), "zombie");
        assert_eq!(linux_process_state_word('T'), "stop");

        // 5. Zero-traffic network interfaces are skipped.
        let net = parse_proc_net_dev(
            "h1\nh2\n  eth0: 1000 10 0 0 0 0 0 0 2000 20 0 0 0 0 0 0\n  eth1: 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0\n",
        );
        assert_eq!(net.interfaces.len(), 1);
        assert_eq!(net.interfaces[0].interface_name, "eth0");

        // 6. Virtualization detection populates HostMetrics.
        assert_eq!(
            detect_linux_virtualization(None, Some("KVM"), Some("QEMU"), None, false),
            ("kvm".to_string(), "guest".to_string())
        );
        assert_eq!(
            detect_linux_virtualization(Some("0::/docker/abc"), None, None, None, false),
            ("docker".to_string(), "guest".to_string())
        );
        write_file(&root.path().join("1/cgroup"), "0::/kubepods/pod123\n")?;
        let host_meta = arm_reader.read_host(1);
        assert_eq!(host_meta.virtualization_system, "kubernetes");
        assert_eq!(host_meta.virtualization_role, "guest");

        // 7. macOS and Windows parsers produce complete metrics.
        let vm_stat = "Mach Virtual Memory Statistics: (page size of 16384 bytes)\nPages free: 10000.\nPages inactive: 20000.\nPages speculative: 1000.\nPages purgeable: 2000.\n";
        let mac_mem = parse_macos_vm_stat(vm_stat, 8 * 1024 * 1024 * 1024).ok_or("mac mem")?;
        assert_eq!(mac_mem.free, 10000 * 16384);
        assert!(mac_mem.used > 0 && mac_mem.percent_used > 0.0);
        assert_eq!(
            parse_macos_loadavg("{ 1.50 1.25 1.00 }"),
            Some(LoadMetrics {
                load1: 1.50,
                load5: 1.25,
                load15: 1.00,
            })
        );
        let mac_cpu = parse_macos_top_cpu("CPU usage: 12.5% user, 7.5% sys, 80.0% idle\n", 8)
            .ok_or("mac cpu")?;
        assert!((mac_cpu.percent_used - 20.0).abs() < 0.01);
        assert_eq!(mac_cpu.cores, 8);
        let mac_disks = parse_df_posix_disks(
            "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/disk3s1 100000 40000 60000 40% /\ndevfs 200 200 0 100% /dev\n",
        );
        assert_eq!(mac_disks.len(), 1);
        assert_eq!(mac_disks[0].disk_path, "/");
        let mac_procs = parse_ps_processes(
            "  123 12.5 4096 R alice /usr/bin/node /usr/bin/node server.js\n",
            1 << 30,
        );
        assert_eq!(mac_procs.len(), 1);
        assert_eq!(mac_procs[0].name, "node");
        assert_eq!(mac_procs[0].status, "running");

        let win_json = r#"{"hostname":"WIN-SRV01","platform":"windows","platformVersion":"10.0.20348","kernelVersion":"20348","uptimeSeconds":3600,"cpu":{"percentUsed":25.5,"cores":4},"memory":{"total":8589934592,"free":2147483648},"disks":[{"diskPath":"C:","total":107374182400,"free":42949672960,"fstype":"NTFS"}],"processes":[{"pid":400,"name":"sqlservr","command":"sqlservr.exe","memoryBytes":536870912,"threads":24,"cpuPercent":8.5}]}"#;
        let (win_host, win_metrics, win_procs) =
            parse_windows_cim_snapshot(win_json).ok_or("win cim")?;
        assert_eq!(win_host, "WIN-SRV01");
        assert_eq!(win_metrics.cpu_metrics.as_ref().map(|c| c.cores), Some(4));
        assert_eq!(win_metrics.disk_metrics.as_ref().map(Vec::len), Some(1));
        assert_eq!(win_procs.len(), 1);
        assert_eq!(win_procs[0].name, "sqlservr");
        Ok(())
    }

    #[test]
    fn resolves_truncated_linux_comm_from_proc_cmdline() -> TestResult {
        // Direct helper checks: 15-byte truncated comm recovered from argv[0].
        assert_eq!(
            resolve_process_name(
                "prometheus-node",
                Some(b"/usr/local/bin/prometheus-node-exporter\0--web.listen-address=:9100\0"),
            ),
            "prometheus-node-exporter"
        );
        // Script shebang case: argv[0] is interpreter, argv[1] is the script whose basename was truncated.
        assert_eq!(
            resolve_process_name(
                "custom-metrics-",
                Some(b"/usr/bin/python3\0/opt/scripts/custom-metrics-collector.py\0--daemon\0"),
            ),
            "custom-metrics-collector.py"
        );
        // Short (< 15 byte) comm is kept verbatim even if argv[0] starts with it.
        assert_eq!(
            resolve_process_name("node", Some(b"/usr/bin/node-exporter\0")),
            "node"
        );
        // Unrelated argv[0] (e.g. symlink / prctl rename) does not overwrite comm.
        assert_eq!(
            resolve_process_name("worker-thread-1", Some(b"/usr/bin/java\0-jar\0app.jar\0")),
            "worker-thread-1"
        );
        // Missing cmdline falls back to comm.
        assert_eq!(
            resolve_process_name("prometheus-node", None),
            "prometheus-node"
        );

        // End-to-end LinuxMetricsReader::read_processes test on a fake /proc tree.
        let root = tempdir()?;
        let pid_stat_line =
            "99 (prometheus-node) S 1 99 99 0 -1 4194304 0 0 0 0 10 5 0 0 20 0 1 0 100 0 250 0\n";
        write_file(&root.path().join("99/stat"), pid_stat_line)?;
        fs::write(
            root.path().join("99/cmdline"),
            b"/usr/bin/prometheus-node-exporter\0--collector.systemd\0",
        )?;
        let reader = LinuxMetricsReader::new(root.path(), root.path());
        let watched = WatchedProcesses {
            names: vec!["prometheus-node-exporter".to_string()],
            ..WatchedProcesses::default()
        };
        let (procs, count) = reader.read_processes(1 << 30, Some(&watched), 10);
        assert_eq!(count, 1);
        let list = procs.ok_or("expected pid 99 process")?;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].pid, 99);
        assert_eq!(list[0].name, "prometheus-node-exporter");
        assert!(list[0].command.contains("prometheus-node-exporter"));
        Ok(())
    }

    #[test]
    fn bsd_metric_parsers_handle_freebsd_and_openbsd_formats() -> TestResult {
        // FreeBSD kern.cp_time (5 space-separated counters: user nice sys intr idle)
        let fbsd_cpu = parse_bsd_cp_time("200 50 100 50 600\n", 4).ok_or("freebsd cpu")?;
        assert_eq!(fbsd_cpu.cores, 4);
        assert!((fbsd_cpu.percent_used - 40.0).abs() < 1e-6);
        assert!((fbsd_cpu.time_user_percent - 20.0).abs() < 1e-6);
        assert!((fbsd_cpu.time_nice_percent - 5.0).abs() < 1e-6);
        assert!((fbsd_cpu.time_system_percent - 10.0).abs() < 1e-6);
        assert!((fbsd_cpu.time_irq_percent - 5.0).abs() < 1e-6);
        assert!((fbsd_cpu.time_idle_percent - 60.0).abs() < 1e-6);

        // OpenBSD kern.cp_time (6 comma-separated counters: user,nice,sys,spin,intr,idle)
        let obsd_cpu = parse_bsd_cp_time("100,0,50,50,50,750\n", 2).ok_or("openbsd cpu")?;
        assert_eq!(obsd_cpu.cores, 2);
        assert!((obsd_cpu.percent_used - 25.0).abs() < 1e-6);
        assert!((obsd_cpu.time_system_percent - 10.0).abs() < 1e-6);
        assert!(parse_bsd_cp_time("0 0 0 0 0", 2).is_none());
        assert!(parse_bsd_cp_time("bad", 2).is_none());

        // FreeBSD & OpenBSD loadavg
        let fbsd_load = parse_bsd_loadavg("{ 0.42 0.31 0.25 }\n").ok_or("fbsd load")?;
        assert!((fbsd_load.load1 - 0.42).abs() < 1e-6);
        let obsd_load = parse_bsd_loadavg("1.10 0.90 0.70").ok_or("obsd load")?;
        assert!((obsd_load.load5 - 0.90).abs() < 1e-6);

        // FreeBSD vm.stats memory (4 GiB total, 4 KiB pages)
        let fbsd_mem = parse_freebsd_vm_memory(
            4 * 1024 * 1024 * 1024,
            4096,
            262_144,
            131_072,
            65_536,
            65_536,
        )
        .ok_or("freebsd mem")?;
        assert_eq!(fbsd_mem.total, 4 * 1024 * 1024 * 1024);
        assert_eq!(fbsd_mem.free, 1024 * 1024 * 1024);
        assert_eq!(fbsd_mem.available, 2 * 1024 * 1024 * 1024);
        assert_eq!(fbsd_mem.used, 2 * 1024 * 1024 * 1024);
        assert!((fbsd_mem.percent_used - 50.0).abs() < 1e-6);
        assert!(parse_freebsd_vm_memory(0, 4096, 1, 0, 0, 0).is_none());

        // OpenBSD top -b -d1 memory
        let top_out = "load averages:  0.12,  0.10,  0.08\n\
            Memory: Real: 512M/1024M act/tot Free: 1536M Cache: 512M Swap: 128M/2048M\n";
        let obsd_mem =
            parse_openbsd_top_memory(4 * 1024 * 1024 * 1024, top_out).ok_or("openbsd mem")?;
        assert_eq!(obsd_mem.free, 1536 * 1024 * 1024);
        assert_eq!(obsd_mem.cached, 512 * 1024 * 1024);
        assert_eq!(obsd_mem.available, 2048 * 1024 * 1024);
        assert!((obsd_mem.percent_used - 50.0).abs() < 1e-6);
        assert_eq!(obsd_mem.swap_total, 2048 * 1024 * 1024);
        assert_eq!(obsd_mem.swap_used, 128 * 1024 * 1024);
        assert!(parse_openbsd_top_memory(4096, "no memory line").is_none());

        // FreeBSD & OpenBSD kern.boottime
        assert_eq!(
            parse_bsd_boottime(
                "{ sec = 1700000000, usec = 123456 } Tue Nov 14 22:13:20 2023\n",
                1700003600
            ),
            Some((1700000000, 3600))
        );
        assert_eq!(
            parse_bsd_boottime("1700000000\n", 1700000100),
            Some((1700000000, 100))
        );
        assert_eq!(parse_bsd_boottime("", 1700000000), None);
        Ok(())
    }
}
