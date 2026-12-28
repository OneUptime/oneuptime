//! Read-only SSH host collector for Linux, FreeBSD and OpenBSD
//! (`packages/Probe/Utils/Host/SshHostCollector.ts` at `9d77202ce4e`).
//!
//! Security invariants:
//! 1. Strict TOFU SSH host-key verification: `check_server_key` checks the
//!    server's raw RFC 4253 public key SHA-256 against `trustedIdentityFingerprint`
//!    BEFORE any credentials are sent or commands run. Missing or mismatched keys
//!    fail with `HostKeyUntrusted` / `HostKeyChanged` and return the presented key
//!    fingerprint (`HostPresentedIdentity`).
//! 2. Zero user input interpolated into remote commands: runs one hardcoded
//!    read-only inspection script reading `uname` and, of what it names, `/proc`, `df`,
//!    `hostname`, `ps` and `systemctl list-units` of Linux, or the commands of a BSD
//!    (`bsd.rs`). Never runs `sudo`.
//! 3. Single authentication attempt: auth failures map directly to
//!    `AuthenticationFailed` so OneUptime halts polling immediately and never
//!    triggers fail2ban or PAM lockouts.
//! 4. Credentials stay strictly in memory and are never logged.

use crate::host::bsd;
use crate::host::otlp::{
    build_host_otlp_metrics, HostCpuUtilizationSnapshot, HostDiskSnapshot, HostFilesystemSnapshot,
    HostLoadAverageSnapshot, HostMemorySnapshot, HostMetricsSnapshot, HostNetworkInterfaceSnapshot,
    HostProcessSnapshot, HostSwapSnapshot, HostSystemdUnitSnapshot,
};
use crate::host::tls::{resolve_pinned_addresses, HostTransportError};
use crate::host::types::{
    bytes_to_hex_colon, HostCollectionCredentials, HostCollectionErrorCode, HostCollectionJob,
    HostCollectionOptions, HostCollectionProtocol, HostCollectionReport, HostCollectionSummary,
    HostConnectionTestJob, HostConnectionTestReport, HostCredentialAuthMethod,
    HostIdentityFingerprint, HostPresentedIdentity, HostPresentedIdentityKind,
};
use crate::host::unread::{self, Part};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::connect_to_one_of;
use parking_lot::Mutex;
use russh::client::{self, Config as SshClientConfig};
use russh::keys::{decode_secret_key, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, Disconnect};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::ErrorKind;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;

const SSH_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const SSH_EXEC_TIMEOUT: Duration = Duration::from_secs(25);
const SSH_MAX_STDOUT_BYTES: usize = 4 * 1024 * 1024;
const MAX_CACHED_HOSTS: usize = 2_000;
const MAX_DELTA_AGE_MS: i64 = 15 * 60 * 1000;
const DEFAULT_MAX_PROCESSES: usize = 25;
const HARD_MAX_PROCESSES: usize = 100;
const HARD_MAX_SYSTEMD_UNITS: usize = 500;
const SECTOR_SIZE_BYTES: f64 = 512.0;

/// Of a host that lets the account in and then answers nothing it is asked.
const NOTHING_READ: &str = "Connected over SSH, but nothing could be read from this host. The probe reads Linux, FreeBSD and OpenBSD. Check that the login may run commands there.";

const SECTION_HEADER_PREFIX: &str = "===ONEUPTIME_SECTION:";
const SECTION_HEADER_SUFFIX: &str = "===";

const EXCLUDED_FS_TYPES: &[&str] = &[
    "autofs",
    "binfmt_misc",
    "bpf",
    "cgroup",
    "cgroup2",
    "configfs",
    "debugfs",
    "devfs",
    "devpts",
    "devtmpfs",
    "efivarfs",
    "erofs",
    "fdescfs",
    "fuse.lxcfs",
    "fuse.portal",
    "fusectl",
    "hugetlbfs",
    "iso9660",
    "cd9660",
    "linprocfs",
    "linsysfs",
    "mfs",
    "mqueue",
    "nsfs",
    "nullfs",
    "overlay",
    "proc",
    "procfs",
    "pstore",
    "ramfs",
    "rpc_pipefs",
    "securityfs",
    "selinuxfs",
    "squashfs",
    "sysfs",
    "tmpfs",
    "tracefs",
];

const EXCLUDED_MOUNT_PREFIXES: &[&str] = &[
    "/snap/",
    "/proc/",
    "/sys/",
    "/dev/",
    "/run/docker/",
    "/var/lib/docker/overlay2/",
    "/var/lib/containerd/",
];

/// Raw cumulative CPU tick counters from `/proc/stat` or UCD-SNMP-MIB (`RawCpuCounters`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RawCpuCounters {
    /// User ticks.
    pub user: f64,
    /// Nice user ticks.
    pub nice: f64,
    /// System/kernel ticks.
    pub system: f64,
    /// Idle ticks.
    pub idle: f64,
    /// I/O wait ticks.
    pub iowait: f64,
    /// Hardware IRQ ticks.
    pub irq: f64,
    /// Software IRQ ticks.
    pub softirq: f64,
    /// Hypervisor steal ticks.
    pub steal: f64,
}

#[derive(Debug, Clone)]
struct HostSampleCacheEntry {
    collected_at_ms: i64,
    cpu_counters: Option<RawCpuCounters>,
    counter_start_time_ms: i64,
}

/// Bounded FIFO delta cache for SSH host collections (`MAX_CACHED_HOSTS = 2000`).
#[derive(Debug, Default, Clone)]
pub struct SshHostCache {
    inner: Arc<Mutex<SshHostCacheInner>>,
}

#[derive(Debug, Default)]
struct SshHostCacheInner {
    entries: HashMap<String, HostSampleCacheEntry>,
    order: VecDeque<String>,
}

impl SshHostCache {
    /// Clears all cached host samples.
    pub fn clear(&self) {
        let mut guard = self.inner.lock();
        guard.entries.clear();
        guard.order.clear();
    }

    fn get(&self, host_id: &str) -> Option<HostSampleCacheEntry> {
        self.inner.lock().entries.get(host_id).cloned()
    }

    fn set(&self, host_id: String, entry: HostSampleCacheEntry) {
        let mut guard = self.inner.lock();
        if !guard.entries.contains_key(&host_id) {
            while guard.entries.len() >= MAX_CACHED_HOSTS {
                if let Some(oldest) = guard.order.pop_front() {
                    guard.entries.remove(&oldest);
                } else {
                    break;
                }
            }
            guard.order.push_back(host_id.clone());
        }
        guard.entries.insert(host_id, entry);
    }
}

/// Extracts canonical SHA-256 fingerprint, OpenSSH display form (`SHA256:...`),
/// and key algorithm from a raw RFC 4253 SSH public key buffer (`extractSshHostKeyIdentity`).
pub fn extract_ssh_host_key_identity(key_bytes: &[u8]) -> HostPresentedIdentity {
    let digest = Sha256::digest(key_bytes);
    let fingerprint256 = bytes_to_hex_colon(digest.as_slice());
    let ssh_fingerprint = HostIdentityFingerprint::to_ssh_display(Some(&fingerprint256));

    let mut key_type = None;
    if key_bytes.len() >= 4 {
        let alg_len =
            u32::from_be_bytes([key_bytes[0], key_bytes[1], key_bytes[2], key_bytes[3]]) as usize;
        if alg_len > 0 && alg_len <= 128 && 4 + alg_len <= key_bytes.len() {
            let slice = &key_bytes[4..4 + alg_len];
            if let Ok(candidate) = std::str::from_utf8(slice) {
                if !candidate.is_empty() && !candidate.contains('\0') {
                    key_type = Some(candidate.to_string());
                }
            }
        }
    }

    HostPresentedIdentity {
        kind: HostPresentedIdentityKind::SshHostKey,
        fingerprint256,
        ssh_fingerprint,
        key_type,
        subject: None,
        issuer: None,
        valid_from: None,
        valid_to: None,
        subject_alt_name: None,
        is_self_signed: None,
        verification_error: None,
    }
}

/// A section of the script: its name, and the command whose answer stands under it.
pub(super) type Section = (&'static str, &'static str);

/// What every host is asked.
const COMMON_SECTIONS: &[Section] = &[
    ("UNAME", "uname -s; uname -m; uname -r"),
    // The name the machine gives itself, which a collector on it sends as `host.name`: not the
    // full one of `hostname -f`.
    ("HOSTNAME", "uname -n || hostname"),
    ("OS_RELEASE", "cat /etc/os-release"),
];

/// What a Linux host is asked, and one of a system the probe does not know.
const LINUX_SECTIONS: &[Section] = &[
    ("IPS", "hostname -I"),
    ("NPROC", "nproc || grep -c \"^processor\" /proc/cpuinfo"),
    ("PROC_STAT", "head -n 1 /proc/stat"),
    ("PROC_MEMINFO", "cat /proc/meminfo"),
    ("PROC_LOADAVG", "cat /proc/loadavg"),
    ("PROC_UPTIME", "cat /proc/uptime"),
    ("DF_BYTES", "df -PT -B1 || df -P -k"),
    ("DF_INODES", "df -PT -i || df -P -i"),
    ("PROC_NET_DEV", "cat /proc/net/dev"),
    ("PROC_DISKSTATS", "cat /proc/diskstats"),
    ("PROC_STATES", "ps -eo stat="),
];

/// The line of the script that asks for one section.
fn section(name: &str, command: &str) -> String {
    format!(
        "echo \"{SECTION_HEADER_PREFIX}{name}{SECTION_HEADER_SUFFIX}\"; {{ {command}; }} 2>/dev/null"
    )
}

/// How many of the busiest processes are asked for.
fn process_limit(options: &HostCollectionOptions) -> usize {
    options
        .max_processes
        .unwrap_or(DEFAULT_MAX_PROCESSES)
        .clamp(1, HARD_MAX_PROCESSES)
}

/// The one command that is run on a host: a script that only reads, on one line and without a single
/// quote of its own, so that a login with another shell (FreeBSD's `csh`, `fish`) hands it to `sh`
/// as it is.
pub fn build_ssh_read_only_command(options: &HostCollectionOptions) -> String {
    let lines = |sections: &[Section]| -> Vec<String> {
        sections
            .iter()
            .map(|(name, command)| section(name, command))
            .collect()
    };
    let common = lines(COMMON_SECTIONS);
    let mut linux = lines(LINUX_SECTIONS);
    let mut freebsd = lines(bsd::FREEBSD_SECTIONS);
    let mut openbsd = lines(bsd::OPENBSD_SECTIONS);

    if options.collect_processes == Some(true) {
        let limit = process_limit(options);
        linux.push(section(
            "TOP_PROCESSES",
            &format!("ps -eo pid=,user=,pcpu=,rss=,comm=,args= --sort=-pcpu | head -n {limit}"),
        ));
        // One more than are wanted, as one of them may stand for the time that none used.
        let of_a_bsd = section(
            "TOP_PROCESSES",
            &format!("{} | head -n {}", bsd::TOP_PROCESSES, limit + 1),
        );
        freebsd.push(of_a_bsd.clone());
        openbsd.push(of_a_bsd);
    }
    if options.collect_services != Some(false) {
        linux.push(section(
            "SYSTEMD_UNITS",
            &format!("systemctl list-units --type=service --all --plain --no-legend --no-pager | head -n {HARD_MAX_SYSTEMD_UNITS}"),
        ));
    }

    // The programs are to answer in English, with a point in their numbers, and still to show the
    // names of files and processes as they are written.
    format!(
        "sh -c 'unset LC_ALL; LC_MESSAGES=C; LC_NUMERIC=C; export LC_MESSAGES LC_NUMERIC; PATH=\"$PATH:/usr/sbin:/sbin\"; {}; case \"$(uname -s)\" in FreeBSD) {};; OpenBSD) {};; *) {};; esac; exit 0'",
        common.join("; "),
        freebsd.join("; "),
        openbsd.join("; "),
        linux.join("; "),
    )
}

/// Splits stdout into keyed sections delimited by `===ONEUPTIME_SECTION:<KEY>===`.
pub fn split_sections(stdout: &str) -> BTreeMap<String, String> {
    let mut sections = BTreeMap::new();
    let mut current_key: Option<String> = None;
    let mut current_lines: Vec<String> = Vec::new();

    for raw_line in stdout.split('\n') {
        let trimmed = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if let Some(inner) = trimmed
            .strip_prefix(SECTION_HEADER_PREFIX)
            .and_then(|s| s.strip_suffix(SECTION_HEADER_SUFFIX))
        {
            if let Some(key) = current_key.take() {
                sections.insert(key, current_lines.join("\n"));
            }
            current_key = Some(inner.to_string());
            current_lines.clear();
            continue;
        }
        if current_key.is_some() {
            current_lines.push(trimmed.to_string());
        }
    }
    if let Some(key) = current_key {
        sections.insert(key, current_lines.join("\n"));
    }
    sections
}

/// Parses aggregate `cpu ...` counters from `/proc/stat`.
pub fn parse_proc_stat(text: &str) -> Option<RawCpuCounters> {
    for line in text.split('\n') {
        let trimmed = line.trim();
        if !trimmed.starts_with("cpu ") {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 5 {
            return None;
        }
        let num = |idx: usize| -> f64 {
            parts
                .get(idx)
                .and_then(|s| s.parse::<f64>().ok())
                .filter(|n| n.is_finite() && *n >= 0.0)
                .unwrap_or(0.0)
        };
        return Some(RawCpuCounters {
            user: num(1),
            nice: num(2),
            system: num(3),
            idle: num(4),
            iowait: num(5),
            irq: num(6),
            softirq: num(7),
            steal: num(8),
        });
    }
    None
}

/// Computes normalized CPU state utilization fractions from cumulative counters
/// (using deltas against `previous` when monotonic, else boot-to-date ratios).
pub fn compute_cpu_utilization_from_counters(
    current: RawCpuCounters,
    previous: Option<RawCpuCounters>,
) -> Option<HostCpuUtilizationSnapshot> {
    let (
        mut d_user,
        mut d_nice,
        mut d_system,
        mut d_idle,
        mut d_iowait,
        mut d_irq,
        mut d_softirq,
        mut d_steal,
    ) = (
        current.user,
        current.nice,
        current.system,
        current.idle,
        current.iowait,
        current.irq,
        current.softirq,
        current.steal,
    );

    if let Some(prev) = previous {
        let diff_user = current.user - prev.user;
        let diff_nice = current.nice - prev.nice;
        let diff_system = current.system - prev.system;
        let diff_idle = current.idle - prev.idle;
        let diff_iowait = current.iowait - prev.iowait;
        let diff_irq = current.irq - prev.irq;
        let diff_softirq = current.softirq - prev.softirq;
        let diff_steal = current.steal - prev.steal;

        let all_non_neg = diff_user >= 0.0
            && diff_nice >= 0.0
            && diff_system >= 0.0
            && diff_idle >= 0.0
            && diff_iowait >= 0.0
            && diff_irq >= 0.0
            && diff_softirq >= 0.0
            && diff_steal >= 0.0;
        let diff_total = diff_user
            + diff_nice
            + diff_system
            + diff_idle
            + diff_iowait
            + diff_irq
            + diff_softirq
            + diff_steal;
        if all_non_neg && diff_total > 0.0 {
            d_user = diff_user;
            d_nice = diff_nice;
            d_system = diff_system;
            d_idle = diff_idle;
            d_iowait = diff_iowait;
            d_irq = diff_irq;
            d_softirq = diff_softirq;
            d_steal = diff_steal;
        }
    }

    let total = d_user + d_nice + d_system + d_idle + d_iowait + d_irq + d_softirq + d_steal;
    if total <= 0.0 {
        return None;
    }

    Some(HostCpuUtilizationSnapshot {
        user: (d_user + d_nice) / total,
        system: (d_system + d_irq + d_softirq) / total,
        idle: d_idle / total,
        wait: Some(d_iowait / total),
        nice: Some(d_nice / total),
        steal: Some(d_steal / total),
        interrupt: Some((d_irq + d_softirq) / total),
    })
}

/// Parses `/proc/meminfo` into OTel-compatible memory and swap snapshots.
pub fn parse_proc_meminfo(text: &str) -> (Option<HostMemorySnapshot>, Option<HostSwapSnapshot>) {
    let mut kb: HashMap<&str, f64> = HashMap::new();
    for line in text.split('\n') {
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() {
            continue;
        }
        if let Some(parsed) = rest
            .split_whitespace()
            .next()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite() && *n >= 0.0)
        {
            kb.insert(key, parsed);
        }
    }

    let memory = kb
        .get("MemTotal")
        .copied()
        .filter(|t| *t > 0.0)
        .map(|total_kb| {
            let free_kb = kb.get("MemFree").copied().unwrap_or(0.0);
            let buffers_kb = kb.get("Buffers").copied().unwrap_or(0.0);
            let cached_kb = kb.get("Cached").copied().unwrap_or(0.0);
            let s_reclaimable_kb = kb.get("SReclaimable").copied().unwrap_or(0.0);
            let s_unreclaim_kb = kb.get("SUnreclaim").copied().unwrap_or(0.0);
            let non_used_kb = free_kb + buffers_kb + cached_kb + s_reclaimable_kb + s_unreclaim_kb;
            let used_kb = (total_kb - non_used_kb).max(0.0);

            HostMemorySnapshot {
                total_bytes: total_kb * 1024.0,
                used_bytes: used_kb * 1024.0,
                free_bytes: free_kb * 1024.0,
                inactive_bytes: None,
                buffered_bytes: Some(buffers_kb * 1024.0),
                cached_bytes: Some(cached_kb * 1024.0),
                slab_reclaimable_bytes: Some(s_reclaimable_kb * 1024.0),
                slab_unreclaimable_bytes: Some(s_unreclaim_kb * 1024.0),
            }
        });

    let swap = kb
        .get("SwapTotal")
        .copied()
        .filter(|t| *t > 0.0)
        .map(|swap_total_kb| {
            let swap_free_kb = kb
                .get("SwapFree")
                .copied()
                .unwrap_or(0.0)
                .min(swap_total_kb);
            let swap_used_kb = (swap_total_kb - swap_free_kb).max(0.0);
            HostSwapSnapshot {
                used_bytes: swap_used_kb * 1024.0,
                free_bytes: swap_free_kb * 1024.0,
                device: Some("swap".to_string()),
            }
        });

    (memory, swap)
}

/// Parses `/proc/loadavg` (`m1`, `m5`, `m15`).
pub fn parse_proc_loadavg(text: &str) -> Option<HostLoadAverageSnapshot> {
    let mut parts = text.split_whitespace();
    let m1 = parts
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|n| n.is_finite() && *n >= 0.0)?;
    let m5 = parts
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0);
    let m15 = parts
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .filter(|n| n.is_finite() && *n >= 0.0);
    Some(HostLoadAverageSnapshot { m1, m5, m15 })
}

/// Parses `/proc/uptime` seconds.
pub fn parse_proc_uptime(text: &str) -> Option<f64> {
    text.split_whitespace()
        .next()?
        .parse::<f64>()
        .ok()
        .filter(|s| s.is_finite() && *s >= 0.0)
}

/// Parses `/etc/os-release` into `(os_description, os_version)`.
pub fn parse_os_release(text: &str) -> (Option<String>, Option<String>) {
    let mut fields: HashMap<&str, String> = HashMap::new();
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, raw_val)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = raw_val
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_string();
        if !key.is_empty() && !val.is_empty() {
            fields.insert(key, val);
        }
    }
    let os_description = fields
        .get("PRETTY_NAME")
        .or_else(|| fields.get("NAME"))
        .cloned();
    let os_version = fields
        .get("VERSION_ID")
        .or_else(|| fields.get("VERSION"))
        .cloned();
    (os_description, os_version)
}

/// Parses `df -PT -B1` or `df -P -k` output into filesystem snapshots.
pub fn parse_df_bytes(text: &str) -> Vec<HostFilesystemSnapshot> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return Vec::new();
    }
    let header = lines[0];
    let has_type = header.contains("Type");
    let multiplier = if header.contains("1024-blocks") || header.contains("1K-blocks") {
        1024.0
    } else {
        1.0
    };
    let min_cols = if has_type { 7 } else { 6 };

    let mut out = Vec::new();
    for line in &lines[1..] {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < min_cols {
            continue;
        }
        let device = parts[0];
        let fs_type = has_type.then(|| parts[1].to_string());
        let (total_idx, used_idx, avail_idx, mount_idx) =
            if has_type { (2, 3, 4, 6) } else { (1, 2, 3, 5) };
        let (Ok(total_raw), Ok(used_raw), Ok(avail_raw)) = (
            parts[total_idx].parse::<f64>(),
            parts[used_idx].parse::<f64>(),
            parts[avail_idx].parse::<f64>(),
        ) else {
            continue;
        };
        let mountpoint = parts[mount_idx..].join(" ").trim().to_string();
        if mountpoint.is_empty()
            || !total_raw.is_finite()
            || !used_raw.is_finite()
            || !avail_raw.is_finite()
            || total_raw <= 0.0
        {
            continue;
        }
        out.push(HostFilesystemSnapshot {
            mountpoint,
            device: device.to_string(),
            fs_type,
            total_bytes: total_raw * multiplier,
            used_bytes: (used_raw * multiplier).max(0.0),
            free_bytes: (avail_raw * multiplier).max(0.0),
            inodes_used: None,
            inodes_free: None,
        });
    }
    out
}

/// Parses `df -PT -i` or `df -P -i` output into `mountpoint -> (used, free)`.
pub fn parse_df_inodes(text: &str) -> HashMap<String, (f64, f64)> {
    let mut by_mount = HashMap::new();
    let lines: Vec<&str> = text
        .split('\n')
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return by_mount;
    }
    let has_type = lines[0].contains("Type");
    let min_cols = if has_type { 7 } else { 6 };

    for line in &lines[1..] {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < min_cols {
            continue;
        }
        let (used_idx, free_idx, mount_idx) = if has_type { (3, 4, 6) } else { (2, 3, 5) };
        let (Ok(used), Ok(free)) = (
            parts[used_idx].parse::<f64>(),
            parts[free_idx].parse::<f64>(),
        ) else {
            continue;
        };
        let mountpoint = parts[mount_idx..].join(" ").trim().to_string();
        if !mountpoint.is_empty()
            && used.is_finite()
            && free.is_finite()
            && used >= 0.0
            && free >= 0.0
        {
            by_mount.insert(mountpoint, (used, free));
        }
    }
    by_mount
}

/// Applies pseudo-filesystem filtering and user `includeMountpoints`/`excludeMountpoints`.
pub fn filter_host_filesystems(
    filesystems: Vec<HostFilesystemSnapshot>,
    options: &HostCollectionOptions,
) -> Vec<HostFilesystemSnapshot> {
    let include_set: Option<HashSet<&str>> = options
        .include_mountpoints
        .as_ref()
        .filter(|v| !v.is_empty())
        .map(|v| v.iter().map(String::as_str).collect());
    let exclude_set: HashSet<&str> = options
        .exclude_mountpoints
        .as_ref()
        .map(|v| v.iter().map(String::as_str).collect())
        .unwrap_or_default();

    let mut seen: HashSet<String> = HashSet::new();
    let mut kept = Vec::new();

    for fs in filesystems {
        if seen.contains(&fs.mountpoint) || exclude_set.contains(fs.mountpoint.as_str()) {
            continue;
        }
        if include_set
            .as_ref()
            .is_some_and(|inc| !inc.contains(fs.mountpoint.as_str()))
        {
            continue;
        }
        if include_set.is_none() {
            if fs.fs_type.as_deref().is_some_and(|ft| {
                let lower = ft.to_ascii_lowercase();
                EXCLUDED_FS_TYPES.contains(&lower.as_str())
            }) {
                continue;
            }
            if EXCLUDED_MOUNT_PREFIXES
                .iter()
                .any(|p| fs.mountpoint.starts_with(p))
            {
                continue;
            }
        }
        seen.insert(fs.mountpoint.clone());
        kept.push(fs);
    }
    kept
}

/// Parses `/proc/net/dev` cumulative network byte counters.
pub fn parse_proc_net_dev(text: &str, start_time_ms: i64) -> Vec<HostNetworkInterfaceSnapshot> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let Some((raw_dev, rest)) = line.split_once(':') else {
            continue;
        };
        let device = raw_dev.trim();
        if device.is_empty() || device == "lo" || device.starts_with("veth") {
            continue;
        }
        let cols: Vec<&str> = rest.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let (Ok(rx), Ok(tx)) = (cols[0].parse::<f64>(), cols[8].parse::<f64>()) else {
            continue;
        };
        if rx.is_finite() && tx.is_finite() && rx >= 0.0 && tx >= 0.0 {
            out.push(HostNetworkInterfaceSnapshot {
                device: device.to_string(),
                receive_bytes: rx,
                transmit_bytes: tx,
                start_time_ms: Some(start_time_ms),
            });
        }
    }
    out
}

fn is_excluded_block_device(device: &str) -> bool {
    // ^(loop|ram|zram|dm-|sr)[0-9]
    for prefix in ["loop", "ram", "zram", "dm-", "sr"] {
        if let Some(rest) = device.strip_prefix(prefix) {
            if rest.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                return true;
            }
        }
    }
    // ^(sd[a-z]+|vd[a-z]+|xvd[a-z]+|hd[a-z]+)[0-9]+$
    for prefix in ["xvd", "sd", "vd", "hd"] {
        if let Some(rest) = device.strip_prefix(prefix) {
            let alpha_len = rest.bytes().take_while(|b| b.is_ascii_lowercase()).count();
            if alpha_len > 0 {
                let tail = &rest[alpha_len..];
                if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    // ^(nvme[0-9]+n[0-9]+)p[0-9]+$
    if let Some(rest) = device.strip_prefix("nvme") {
        let d1 = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if d1 > 0 && rest.as_bytes().get(d1) == Some(&b'n') {
            let after_n = &rest[d1 + 1..];
            let d2 = after_n.bytes().take_while(|b| b.is_ascii_digit()).count();
            if d2 > 0 && after_n.as_bytes().get(d2) == Some(&b'p') {
                let tail = &after_n[d2 + 1..];
                if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                    return true;
                }
            }
        }
    }
    false
}

/// Parses `/proc/diskstats` whole-disk read/write byte counters.
pub fn parse_proc_diskstats(text: &str, start_time_ms: i64) -> Vec<HostDiskSnapshot> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let cols: Vec<&str> = line.split_whitespace().collect();
        if cols.len() < 10 {
            continue;
        }
        let device = cols[2];
        if device.is_empty() || is_excluded_block_device(device) {
            continue;
        }
        let (Ok(sr), Ok(sw)) = (cols[5].parse::<f64>(), cols[9].parse::<f64>()) else {
            continue;
        };
        if sr.is_finite() && sw.is_finite() && sr >= 0.0 && sw >= 0.0 {
            out.push(HostDiskSnapshot {
                device: device.to_string(),
                read_bytes: sr * SECTOR_SIZE_BYTES,
                write_bytes: sw * SECTOR_SIZE_BYTES,
                start_time_ms: Some(start_time_ms),
            });
        }
    }
    out
}

/// Parses the output of `ps` with the column stat into process counts keyed by OTel status.
pub fn parse_process_state_counts(text: &str) -> BTreeMap<String, u64> {
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for line in text.split('\n') {
        let Some(ch) = line.trim().chars().next() else {
            continue;
        };
        let status = match ch.to_ascii_uppercase() {
            'R' => "running",
            'S' => "sleeping",
            'D' => "blocked",
            'I' => "idle",
            'Z' => "zombie",
            'T' => "stopped",
            // On FreeBSD: a process of the kernel that waits for an interrupt, and one that waits
            // for a lock.
            'W' => "idle",
            'L' => "locked",
            _ => "unknown",
        };
        *counts.entry(status.to_string()).or_insert(0) += 1;
    }
    counts
}

/// Parses the output of `ps` with the columns pid, user, pcpu, rss, comm and args.
pub fn parse_top_processes(text: &str, cpu_cores: f64) -> Vec<HostProcessSnapshot> {
    let mut out = Vec::new();
    let effective_cores = cpu_cores.max(1.0);
    for line in text.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.len() < 5 {
            continue;
        }
        let pid = parts[0];
        let owner = parts[1];
        let pcpu = parts[2].parse::<f64>().ok();
        let rss_kb = parts[3].parse::<f64>().ok();
        let executable_name = parts[4];
        let cmd_joined = parts[5..].join(" ");
        let command: String = cmd_joined.chars().take(512).collect();
        if pid.is_empty() || executable_name.is_empty() {
            continue;
        }
        out.push(HostProcessSnapshot {
            pid: pid.to_string(),
            executable_name: executable_name.to_string(),
            command: (!command.is_empty()).then_some(command),
            owner: (!owner.is_empty()).then(|| owner.to_string()),
            cpu_utilization: pcpu
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v / (100.0 * effective_cores)).min(1.0)),
            memory_rss_bytes: rss_kb
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| (v * 1024.0).round()),
        });
    }
    out
}

/// Parses `systemctl list-units --type=service --all --plain --no-legend --no-pager` output.
pub fn parse_systemd_units(text: &str) -> Vec<HostSystemdUnitSnapshot> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 4 {
            continue;
        }
        let name = parts[0];
        let active_state = parts[2].to_ascii_lowercase();
        if !name.ends_with(".service") {
            continue;
        }
        out.push(HostSystemdUnitSnapshot {
            name: name.to_string(),
            active_state,
        });
    }
    out
}

/// What a host says of itself in the way of its own system: `/proc` on Linux, the commands of a BSD.
#[derive(Debug, Default)]
pub(super) struct SystemReadings {
    pub(super) ip_addresses: Vec<String>,
    pub(super) cpu_cores: Option<f64>,
    pub(super) raw_cpu_counters: Option<RawCpuCounters>,
    pub(super) memory: Option<HostMemorySnapshot>,
    pub(super) swap: Option<HostSwapSnapshot>,
    pub(super) load_average: Option<HostLoadAverageSnapshot>,
    pub(super) uptime_seconds: Option<f64>,
    pub(super) filesystems: Vec<HostFilesystemSnapshot>,
    pub(super) network_interfaces: Vec<HostNetworkInterfaceSnapshot>,
    pub(super) disks: Vec<HostDiskSnapshot>,
    /// Whether it keeps from this account what others run.
    pub(super) hides_processes: bool,
}

fn linux_readings(sections: &BTreeMap<String, String>, start_time_ms: i64) -> SystemReadings {
    let answer = |name: &str| sections.get(name).map_or("", String::as_str);

    let (memory, swap) = parse_proc_meminfo(answer("PROC_MEMINFO"));
    let mut filesystems = parse_df_bytes(answer("DF_BYTES"));
    let inodes_by_mount = parse_df_inodes(answer("DF_INODES"));
    for fs in &mut filesystems {
        if let Some((used, free)) = inodes_by_mount.get(&fs.mountpoint) {
            fs.inodes_used = Some(*used);
            fs.inodes_free = Some(*free);
        }
    }

    SystemReadings {
        ip_addresses: answer("IPS")
            .split_whitespace()
            .filter(|ip| *ip != "127.0.0.1" && *ip != "::1")
            .map(ToString::to_string)
            .collect(),
        cpu_cores: answer("NPROC").trim().parse::<f64>().ok(),
        raw_cpu_counters: parse_proc_stat(answer("PROC_STAT")),
        memory,
        swap,
        load_average: parse_proc_loadavg(answer("PROC_LOADAVG")),
        uptime_seconds: parse_proc_uptime(answer("PROC_UPTIME")),
        filesystems,
        network_interfaces: parse_proc_net_dev(answer("PROC_NET_DEV"), start_time_ms),
        disks: parse_proc_diskstats(answer("PROC_DISKSTATS"), start_time_ms),
        hides_processes: false,
    }
}

/// Parsed SSH telemetry ready for OTLP conversion and summary reporting.
#[derive(Debug)]
pub struct ParsedSshHostTelemetry {
    /// Normalized host metrics snapshot.
    pub snapshot: HostMetricsSnapshot,
    /// Host collection summary.
    pub summary: HostCollectionSummary,
    /// Raw CPU counters for next poll's delta calculation.
    pub raw_cpu_counters: Option<RawCpuCounters>,
}

/// Parses full sectioned SSH command stdout (`parseSshProbeOutput`).
pub fn parse_ssh_probe_output(
    stdout: &str,
    host_identifier: &str,
    collected_at_ms: i64,
    previous_cpu_counters: Option<RawCpuCounters>,
    counter_start_time_ms: Option<i64>,
    options: &HostCollectionOptions,
) -> ParsedSshHostTelemetry {
    let sections = split_sections(stdout);
    let answer = |name: &str| sections.get(name).map_or("", String::as_str);
    let start_time_ms = counter_start_time_ms.unwrap_or(collected_at_ms);

    let mut uname = answer("UNAME")
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(ToString::to_string);
    let (system, arch, kernel_release) = (uname.next(), uname.next(), uname.next());
    let system = system.unwrap_or_else(|| "Linux".to_string());
    let is_bsd = matches!(system.as_str(), "FreeBSD" | "OpenBSD");

    let hostname = answer("HOSTNAME")
        .trim()
        .split('\n')
        .next()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(ToString::to_string);

    let (os_description, os_ver_release) = parse_os_release(answer("OS_RELEASE"));
    // OpenBSD has no file that names it, nor had FreeBSD before version 13.
    let os_description = os_description.or_else(|| {
        let release = kernel_release.as_ref().filter(|_| is_bsd)?;
        Some(format!("{system} {release}"))
    });
    let os_version = os_ver_release.or(kernel_release);

    let readings = if is_bsd {
        bsd::readings(&sections, start_time_ms)
    } else {
        linux_readings(&sections, start_time_ms)
    };
    let cpu_cores = readings
        .cpu_cores
        .filter(|cores| cores.is_finite() && *cores > 0.0)
        .map(f64::round);
    let raw_cpu_counters = readings.raw_cpu_counters;
    let mut cpu_utilization = raw_cpu_counters
        .and_then(|raw| compute_cpu_utilization_from_counters(raw, previous_cpu_counters));
    if let Some(cpu) = cpu_utilization.as_mut().filter(|_| is_bsd) {
        // These systems do not count what a CPU waits for.
        cpu.wait = None;
        cpu.steal = None;
    }

    let has_filesystems = !readings.filesystems.is_empty();
    let filesystems = filter_host_filesystems(readings.filesystems, options);

    let mut processes = parse_top_processes(answer("TOP_PROCESSES"), cpu_cores.unwrap_or(1.0));
    if is_bsd {
        processes.retain(|process| process.command.as_deref() != Some(bsd::IDLE_PROCESS));
        processes.truncate(process_limit(options));
    }
    let systemd_units = parse_systemd_units(answer("SYSTEMD_UNITS"));

    let cpu_percent = cpu_utilization
        .as_ref()
        .map(|c| ((c.user + c.system) * 1000.0).round() / 10.0);
    let (total_memory_bytes, memory_percent) = match &readings.memory {
        Some(m) if m.total_bytes > 0.0 => (
            Some(m.total_bytes.round() as u64),
            Some(((m.used_bytes / m.total_bytes) * 1000.0).round() / 10.0),
        ),
        _ => (None, None),
    };

    let snapshot = HostMetricsSnapshot {
        host_identifier: host_identifier.to_string(),
        collected_at_ms,
        protocol: HostCollectionProtocol::Ssh,
        os_type: Some(system.to_ascii_lowercase()),
        os_description,
        os_version,
        arch,
        ip_addresses: readings.ip_addresses,
        cpu_cores,
        cpu_utilization,
        memory: readings.memory,
        swap: readings.swap,
        load_average: readings.load_average,
        uptime_seconds: readings.uptime_seconds,
        filesystems,
        network_interfaces: readings.network_interfaces,
        disks: readings.disks,
        process_counts_by_status: parse_process_state_counts(answer("PROC_STATES")),
        processes,
        systemd_units,
        windows_services: Vec::new(),
        hardware_metrics: Vec::new(),
        extra_resource_attributes: BTreeMap::new(),
    };

    let warnings = missing_parts(
        &system,
        &snapshot,
        has_filesystems,
        readings.hides_processes,
        options.collect_services != Some(false),
    );

    let summary = HostCollectionSummary {
        hostname,
        os_type: snapshot.os_type.clone(),
        os_description: snapshot.os_description.clone(),
        os_version: snapshot.os_version.clone(),
        arch: snapshot.arch.clone(),
        ip_addresses: (!snapshot.ip_addresses.is_empty()).then(|| snapshot.ip_addresses.clone()),
        cpu_cores: cpu_cores.map(|c| c as u64),
        cpu_percent,
        memory_percent,
        total_memory_bytes,
        filesystem_count: Some(snapshot.filesystems.len()),
        service_count: Some(snapshot.systemd_units.len()),
        warnings: (!warnings.is_empty()).then_some(warnings),
        ..HostCollectionSummary::default()
    };

    ParsedSshHostTelemetry {
        snapshot,
        summary,
        raw_cpu_counters,
    }
}

/// What is said of the parts that the answers of a host leave out: part by part, or once for all of
/// them where the probe does not know the system.
fn missing_parts(
    system: &str,
    snapshot: &HostMetricsSnapshot,
    has_filesystems: bool,
    hides_processes: bool,
    wants_services: bool,
) -> Vec<String> {
    let is_known = matches!(system, "Linux" | "FreeBSD" | "OpenBSD");
    if !is_known && snapshot.cpu_utilization.is_none() && snapshot.memory.is_none() {
        return vec![unread::unknown_system(system)];
    }
    let mut missing: Vec<String> = [
        (Part::CpuUsage, snapshot.cpu_utilization.is_some()),
        (Part::Memory, snapshot.memory.is_some()),
        (Part::LoadAverage, snapshot.load_average.is_some()),
        (Part::Uptime, snapshot.uptime_seconds.is_some()),
        (Part::Disks, has_filesystems),
        (
            Part::NetworkTraffic,
            !snapshot.network_interfaces.is_empty(),
        ),
        (Part::DiskActivity, !snapshot.disks.is_empty()),
        (
            Part::Processes,
            !snapshot.process_counts_by_status.is_empty(),
        ),
    ]
    .into_iter()
    .filter(|(_, is_there)| !is_there)
    .map(|(part, _)| part.missing_because(unread::NO_ANSWER))
    .collect();
    if hides_processes {
        missing.push(unread::OWN_PROCESSES.to_string());
    }
    if wants_services && snapshot.systemd_units.is_empty() {
        missing.push(unread::NO_SYSTEMD.to_string());
    }
    missing
}

/// Outcome of a single SSH read-only command execution.
#[derive(Debug, Clone)]
pub struct SshExecResult {
    /// Whether SSH connection, host-key verification, auth, and exec all succeeded.
    pub succeeded: bool,
    /// Collected UTF-8 stdout (capped at 4 MiB).
    pub stdout: Option<String>,
    /// Classified error code when `succeeded == false`.
    pub error_code: Option<HostCollectionErrorCode>,
    /// Error message when `succeeded == false`.
    pub error_message: Option<String>,
    /// Presented SSH host key on `HostKeyUntrusted` / `HostKeyChanged`.
    pub presented_identity: Option<HostPresentedIdentity>,
}

/// Abstract SSH command executor (live `russh` in production, mockable in unit tests).
#[async_trait]
pub trait SshCommandExecutor: Send + Sync + std::fmt::Debug {
    /// Connects to `address:port`, verifies host key, authenticates once, and executes `command`.
    async fn execute(
        &self,
        address: &str,
        port: u16,
        credentials: &HostCollectionCredentials,
        trusted_identity_fingerprint: Option<&str>,
        command: &str,
    ) -> SshExecResult;
}

/// Live pure-Rust `russh` SSH command executor with SSRF DNS pinning and strict TOFU host keys.
#[derive(Debug, Clone)]
pub struct LiveSshCommandExecutor {
    allow_loopback_for_tests: bool,
}

impl Default for LiveSshCommandExecutor {
    fn default() -> Self {
        Self::new()
    }
}

impl LiveSshCommandExecutor {
    /// Creates a production SSH executor enforcing SSRF IP checks before connecting.
    pub fn new() -> Self {
        Self {
            allow_loopback_for_tests: false,
        }
    }

    /// Creates an executor that permits loopback targets (for in-process `russh` server tests).
    #[cfg(test)]
    pub fn for_local_tests() -> Self {
        Self {
            allow_loopback_for_tests: true,
        }
    }
}

#[derive(Debug, Clone)]
struct HostKeyCheckState {
    error_code: Option<HostCollectionErrorCode>,
    presented: Option<HostPresentedIdentity>,
}

struct PinningSshClientHandler {
    trusted_fingerprint: Option<String>,
    state: Arc<Mutex<HostKeyCheckState>>,
}

impl client::Handler for PinningSshClientHandler {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let pub_key = server_public_key.public_key();
        let raw_bytes = match pub_key.to_bytes() {
            Ok(b) => b,
            Err(_) => {
                let mut g = self.state.lock();
                g.error_code = Some(HostCollectionErrorCode::ProtocolError);
                return Ok(false);
            }
        };
        let identity = extract_ssh_host_key_identity(&raw_bytes);
        let mut guard = self.state.lock();
        guard.presented = Some(identity.clone());

        let Some(ref trusted) = self.trusted_fingerprint else {
            guard.error_code = Some(HostCollectionErrorCode::HostKeyUntrusted);
            return Ok(false);
        };

        if !HostIdentityFingerprint::are_equal(Some(trusted), Some(&identity.fingerprint256)) {
            guard.error_code = Some(HostCollectionErrorCode::HostKeyChanged);
            return Ok(false);
        }

        Ok(true)
    }
}

#[async_trait]
impl SshCommandExecutor for LiveSshCommandExecutor {
    async fn execute(
        &self,
        address: &str,
        port: u16,
        credentials: &HostCollectionCredentials,
        trusted_identity_fingerprint: Option<&str>,
        command: &str,
    ) -> SshExecResult {
        // Validate credentials before opening any socket.
        let decoded_key = match validate_ssh_credentials(credentials) {
            Ok(key) => key,
            Err(err_result) => return *err_result,
        };

        let tcp_stream = match self.connect_pinned_tcp(address, port).await {
            Ok(stream) => stream,
            Err(err_result) => return *err_result,
        };

        let mut handle = match perform_ssh_handshake(tcp_stream, trusted_identity_fingerprint).await
        {
            Ok(handle) => handle,
            Err(err_result) => return *err_result,
        };

        // Single authentication attempt — never retry to prevent fail2ban/PAM lockout.
        if let Err(err_result) =
            authenticate_ssh_session(&mut handle, credentials, decoded_key).await
        {
            return *err_result;
        }

        // Open one exec channel and read bounded stdout within SSH_EXEC_TIMEOUT.
        run_ssh_exec_channel(&mut handle, command).await
    }
}

fn ssh_failure_result(code: HostCollectionErrorCode, message: String) -> SshExecResult {
    SshExecResult {
        succeeded: false,
        stdout: None,
        error_code: Some(code),
        error_message: Some(message),
        presented_identity: None,
    }
}

fn validate_ssh_credentials(
    credentials: &HostCollectionCredentials,
) -> Result<Option<Arc<PrivateKey>>, Box<SshExecResult>> {
    match credentials.auth_method {
        HostCredentialAuthMethod::SshKey => {
            let Some(pem) = credentials
                .ssh_private_key
                .as_deref()
                .filter(|s| !s.is_empty())
            else {
                return Err(Box::new(ssh_failure_result(
                    HostCollectionErrorCode::AuthenticationFailed,
                    "No SSH private key is configured for this host.".to_string(),
                )));
            };
            match decode_secret_key(pem, credentials.ssh_passphrase.as_deref()) {
                Ok(key) => Ok(Some(Arc::new(key))),
                Err(_) => Err(Box::new(ssh_failure_result(
                    HostCollectionErrorCode::AuthenticationFailed,
                    "SSH authentication was rejected by the host. Check the username, SSH key, or password and click Try again."
                        .to_string(),
                ))),
            }
        }
        HostCredentialAuthMethod::SshPassword => {
            if credentials.password.as_deref().is_none_or(str::is_empty) {
                return Err(Box::new(ssh_failure_result(
                    HostCollectionErrorCode::AuthenticationFailed,
                    "No SSH password is configured for this host.".to_string(),
                )));
            }
            Ok(None)
        }
        other => Err(Box::new(ssh_failure_result(
            HostCollectionErrorCode::AuthenticationFailed,
            format!("Unsupported SSH auth method: {}.", other.as_str()),
        ))),
    }
}

impl LiveSshCommandExecutor {
    async fn connect_pinned_tcp(
        &self,
        address: &str,
        port: u16,
    ) -> Result<TcpStream, Box<SshExecResult>> {
        let pinned_ips: Vec<IpAddr> = if self.allow_loopback_for_tests {
            let clean = address.trim().trim_start_matches('[').trim_end_matches(']');
            match clean.parse::<IpAddr>() {
                Ok(ip) => vec![ip],
                Err(_) => resolve_pinned_addresses(address, port)
                    .await
                    .map_err(|e| Box::new(transport_error_to_ssh_result(e)))?,
            }
        } else {
            resolve_pinned_addresses(address, port)
                .await
                .map_err(|e| Box::new(transport_error_to_ssh_result(e)))?
        };

        let addresses: Vec<SocketAddr> = (pinned_ips.into_iter())
            .map(|ip| SocketAddr::new(ip, port))
            .collect();
        let connecting = connect_to_one_of(&addresses);
        let (code, message) = match tokio::time::timeout(SSH_CONNECT_TIMEOUT, connecting).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(_)) if addresses.is_empty() => (
                HostCollectionErrorCode::Unreachable,
                format!("Could not reach SSH host {address}:{port}."),
            ),
            Ok(Err(error)) => classify_ssh_io_error(&error),
            Err(_) => (
                HostCollectionErrorCode::Timeout,
                format!("SSH connection timed out connecting to {address}:{port}."),
            ),
        };
        Err(Box::new(ssh_failure_result(code, message)))
    }
}

async fn perform_ssh_handshake(
    tcp_stream: TcpStream,
    trusted_identity_fingerprint: Option<&str>,
) -> Result<client::Handle<PinningSshClientHandler>, Box<SshExecResult>> {
    let check_state = Arc::new(Mutex::new(HostKeyCheckState {
        error_code: None,
        presented: None,
    }));
    let handler = PinningSshClientHandler {
        trusted_fingerprint: trusted_identity_fingerprint
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string),
        state: Arc::clone(&check_state),
    };
    let config = Arc::new(SshClientConfig {
        inactivity_timeout: Some(SSH_EXEC_TIMEOUT),
        ..SshClientConfig::default()
    });

    match tokio::time::timeout(
        SSH_CONNECT_TIMEOUT,
        client::connect_stream(config, tcp_stream, handler),
    )
    .await
    {
        Ok(Ok(handle)) => Ok(handle),
        Ok(Err(err)) => {
            let guard = check_state.lock().clone();
            if let (Some(code), Some(identity)) = (guard.error_code, guard.presented) {
                let display_fp = identity
                    .ssh_fingerprint
                    .as_deref()
                    .unwrap_or(&identity.fingerprint256);
                let message = if code == HostCollectionErrorCode::HostKeyUntrusted {
                    format!(
                        "This host's SSH key ({display_fp}) is not yet trusted. Verify the fingerprint on the host and trust it to start collection."
                    )
                } else {
                    format!(
                        "This host presented a different SSH key ({display_fp}) than the pinned fingerprint. Confirm the host was rebuilt or rekeyed before trusting the new key."
                    )
                };
                return Err(Box::new(SshExecResult {
                    succeeded: false,
                    stdout: None,
                    error_code: Some(code),
                    error_message: Some(message),
                    presented_identity: Some(identity),
                }));
            }
            let (code, msg) = classify_russh_error(&err);
            Err(Box::new(ssh_failure_result(code, msg)))
        }
        Err(_) => Err(Box::new(ssh_failure_result(
            HostCollectionErrorCode::Timeout,
            format!(
                "SSH handshake timed out after {}ms.",
                SSH_CONNECT_TIMEOUT.as_millis()
            ),
        ))),
    }
}

async fn authenticate_ssh_session(
    handle: &mut client::Handle<PinningSshClientHandler>,
    credentials: &HostCollectionCredentials,
    decoded_key: Option<Arc<PrivateKey>>,
) -> Result<(), Box<SshExecResult>> {
    let username = credentials.username.as_deref().unwrap_or("");
    let auth_ok = match credentials.auth_method {
        HostCredentialAuthMethod::SshKey => {
            let Some(key_arc) = decoded_key else {
                return Err(Box::new(ssh_failure_result(
                    HostCollectionErrorCode::AuthenticationFailed,
                    "No SSH private key is configured for this host.".to_string(),
                )));
            };
            let hash_alg = handle
                .best_supported_rsa_hash()
                .await
                .ok()
                .flatten()
                .flatten();
            let key_with_alg = PrivateKeyWithHashAlg::new(key_arc, hash_alg);
            tokio::time::timeout(
                SSH_CONNECT_TIMEOUT,
                handle.authenticate_publickey(username, key_with_alg),
            )
            .await
        }
        HostCredentialAuthMethod::SshPassword => {
            let password = credentials.password.as_deref().unwrap_or("");
            tokio::time::timeout(
                SSH_CONNECT_TIMEOUT,
                handle.authenticate_password(username, password),
            )
            .await
        }
        _ => unreachable!("checked before TCP connect"),
    };

    match auth_ok {
        Ok(Ok(res)) if res.success() => Ok(()),
        Ok(Ok(_)) => {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
            Err(Box::new(ssh_failure_result(
                HostCollectionErrorCode::AuthenticationFailed,
                "SSH authentication was rejected by the host. Check the username, SSH key, or password and click Try again."
                    .to_string(),
            )))
        }
        Ok(Err(err)) => {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
            let (code, msg) = classify_russh_error(&err);
            Err(Box::new(ssh_failure_result(code, msg)))
        }
        Err(_) => {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;
            Err(Box::new(ssh_failure_result(
                HostCollectionErrorCode::Timeout,
                "SSH authentication timed out.".to_string(),
            )))
        }
    }
}

async fn run_ssh_exec_channel(
    handle: &mut client::Handle<PinningSshClientHandler>,
    command: &str,
) -> SshExecResult {
    let exec_outcome = tokio::time::timeout(SSH_EXEC_TIMEOUT, async {
        let mut channel = handle.channel_open_session().await.map_err(|e| {
            (
                HostCollectionErrorCode::PermissionDenied,
                format!("Could not open SSH session channel: {e}"),
            )
        })?;
        channel
            .exec(true, command.as_bytes().to_vec())
            .await
            .map_err(|e| {
                (
                    HostCollectionErrorCode::PermissionDenied,
                    format!("Could not execute read-only SSH inspection command: {e}"),
                )
            })?;

        let mut stdout_buf: Vec<u8> = Vec::new();
        while let Some(msg) = channel.wait().await {
            match msg {
                ChannelMsg::Data { data } => {
                    if stdout_buf.len() + data.len() <= SSH_MAX_STDOUT_BYTES {
                        stdout_buf.extend_from_slice(&data);
                    }
                }
                ChannelMsg::ExtendedData { .. } => {
                    // Drain stderr so the channel never blocks on backpressure.
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        Ok::<String, (HostCollectionErrorCode, String)>(
            String::from_utf8_lossy(&stdout_buf).into_owned(),
        )
    })
    .await;

    let _ = handle.disconnect(Disconnect::ByApplication, "", "").await;

    match exec_outcome {
        Ok(Ok(stdout)) => SshExecResult {
            succeeded: true,
            stdout: Some(stdout),
            error_code: None,
            error_message: None,
            presented_identity: None,
        },
        Ok(Err((code, msg))) => ssh_failure_result(code, msg),
        Err(_) => ssh_failure_result(
            HostCollectionErrorCode::Timeout,
            format!(
                "SSH telemetry command did not complete within {}ms.",
                SSH_EXEC_TIMEOUT.as_millis()
            ),
        ),
    }
}

fn transport_error_to_ssh_result(err: HostTransportError) -> SshExecResult {
    let mapped = err.into_mapped();
    SshExecResult {
        succeeded: false,
        stdout: None,
        error_code: Some(mapped.error_code),
        error_message: Some(mapped.error_message),
        presented_identity: mapped.presented_identity,
    }
}

fn classify_ssh_io_error(err: &std::io::Error) -> (HostCollectionErrorCode, String) {
    match err.kind() {
        ErrorKind::TimedOut => (
            HostCollectionErrorCode::Timeout,
            format!("SSH connection timed out: {err}"),
        ),
        ErrorKind::ConnectionRefused => (
            HostCollectionErrorCode::Unreachable,
            format!("Could not reach SSH host (ECONNREFUSED): {err}"),
        ),
        ErrorKind::ConnectionReset | ErrorKind::UnexpectedEof => (
            HostCollectionErrorCode::Unreachable,
            format!("Could not reach SSH host (ECONNRESET): {err}"),
        ),
        ErrorKind::HostUnreachable => (
            HostCollectionErrorCode::Unreachable,
            format!("Could not reach SSH host (EHOSTUNREACH): {err}"),
        ),
        ErrorKind::NetworkUnreachable => (
            HostCollectionErrorCode::Unreachable,
            format!("Could not reach SSH host (ENETUNREACH): {err}"),
        ),
        _ => (
            HostCollectionErrorCode::Unreachable,
            format!("Could not reach SSH host: {err}"),
        ),
    }
}

fn classify_russh_error(err: &russh::Error) -> (HostCollectionErrorCode, String) {
    match err {
        // The login, or the key for it, which could not be read.
        russh::Error::NotAuthenticated
        | russh::Error::NoAuthMethod
        | russh::Error::UnsupportedAuthMethod
        | russh::Error::CouldNotReadKey
        | russh::Error::Keys(_)
        | russh::Error::SshKey(_) => (
            HostCollectionErrorCode::AuthenticationFailed,
            "SSH authentication was rejected by the host. Check the username, SSH key, or password and click Try again."
                .to_string(),
        ),
        russh::Error::ConnectionTimeout
        | russh::Error::KeepaliveTimeout
        | russh::Error::InactivityTimeout
        | russh::Error::Elapsed(_) => (
            HostCollectionErrorCode::Timeout,
            format!("SSH connection timed out: {err}"),
        ),
        russh::Error::IO(err) => classify_ssh_io_error(err),
        // Such as two sides without a key exchange in common, which it names.
        _ => (HostCollectionErrorCode::ProtocolError, err.to_string()),
    }
}

/// Runs a full read-only SSH host collection (`SshHostCollector.collect`).
pub async fn collect_ssh_host(
    job: &HostCollectionJob,
    cache: &SshHostCache,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    executor: &dyn SshCommandExecutor,
) -> HostCollectionReport {
    let started_at = now();
    let command = build_ssh_read_only_command(&job.options);
    let exec_result = executor
        .execute(
            &job.address,
            job.port,
            &job.credentials,
            job.trusted_identity_fingerprint.as_deref(),
            &command,
        )
        .await;
    let finished_at = now();
    let finished_at_ms = finished_at.timestamp_millis();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    if !exec_result.succeeded {
        return HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: false,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: None,
            summary: None,
            error_code: Some(
                exec_result
                    .error_code
                    .unwrap_or(HostCollectionErrorCode::Unknown),
            ),
            error_message: Some(
                exec_result
                    .error_message
                    .unwrap_or_else(|| "SSH host collection failed.".to_string()),
            ),
            presented_identity: exec_result.presented_identity,
        };
    }

    let cached = cache.get(&job.host_id);
    let has_fresh_previous = cached.as_ref().is_some_and(|c| {
        finished_at_ms >= c.collected_at_ms
            && finished_at_ms - c.collected_at_ms <= MAX_DELTA_AGE_MS
    });
    let prev_cpu = if has_fresh_previous {
        cached.as_ref().and_then(|c| c.cpu_counters)
    } else {
        None
    };
    let counter_start_ms = cached
        .as_ref()
        .map(|c| c.counter_start_time_ms)
        .unwrap_or(finished_at_ms);

    let mut parsed = parse_ssh_probe_output(
        exec_result.stdout.as_deref().unwrap_or(""),
        &job.host_identifier,
        finished_at_ms,
        prev_cpu,
        Some(counter_start_ms),
        &job.options,
    );

    cache.set(
        job.host_id.clone(),
        HostSampleCacheEntry {
            collected_at_ms: finished_at_ms,
            cpu_counters: parsed.raw_cpu_counters,
            counter_start_time_ms: counter_start_ms,
        },
    );

    let built = build_host_otlp_metrics(&parsed.snapshot);
    if built.datapoint_count == 0 {
        return HostCollectionReport {
            host_id: job.host_id.clone(),
            settings_version: job.settings_version,
            succeeded: false,
            collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            duration_ms,
            resource_metrics: None,
            summary: Some(parsed.summary),
            error_code: Some(HostCollectionErrorCode::UnsupportedOs),
            error_message: Some(NOTHING_READ.to_string()),
            presented_identity: None,
        };
    }

    parsed.summary.resource_count = Some(built.resource_count);
    parsed.summary.datapoint_count = Some(built.datapoint_count);

    HostCollectionReport {
        host_id: job.host_id.clone(),
        settings_version: job.settings_version,
        succeeded: true,
        collected_at: finished_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        duration_ms,
        resource_metrics: Some(built.resource_metrics),
        summary: Some(parsed.summary),
        error_code: None,
        error_message: None,
        presented_identity: None,
    }
}

/// Runs a read-only SSH connection test (`SshHostCollector.test`), which reads what a collection
/// with the options of a new host reads, so that it says the same of what is missing.
pub async fn test_ssh_host(
    job: &HostConnectionTestJob,
    now: &(dyn Fn() -> DateTime<Utc> + Send + Sync),
    executor: &dyn SshCommandExecutor,
) -> HostConnectionTestReport {
    let started_at = now();
    let command = build_ssh_read_only_command(&HostCollectionOptions::default());
    let exec_result = executor
        .execute(
            &job.address,
            job.port,
            &job.credentials,
            job.trusted_identity_fingerprint.as_deref(),
            &command,
        )
        .await;
    let finished_at = now();
    let duration_ms =
        u64::try_from((finished_at - started_at).num_milliseconds().max(0)).unwrap_or(0);

    if !exec_result.succeeded {
        return HostConnectionTestReport {
            host_connection_test_id: job.host_connection_test_id.clone(),
            succeeded: false,
            duration_ms,
            summary: None,
            error_code: Some(
                exec_result
                    .error_code
                    .unwrap_or(HostCollectionErrorCode::Unknown),
            ),
            error_message: Some(
                exec_result
                    .error_message
                    .unwrap_or_else(|| "SSH connection test failed.".to_string()),
            ),
            presented_identity: exec_result.presented_identity,
        };
    }

    let parsed = parse_ssh_probe_output(
        exec_result.stdout.as_deref().unwrap_or(""),
        &job.address,
        finished_at.timestamp_millis(),
        None,
        None,
        &HostCollectionOptions::default(),
    );
    let is_read = build_host_otlp_metrics(&parsed.snapshot).datapoint_count > 0;

    HostConnectionTestReport {
        host_connection_test_id: job.host_connection_test_id.clone(),
        succeeded: is_read,
        duration_ms,
        summary: Some(parsed.summary),
        error_code: (!is_read).then_some(HostCollectionErrorCode::UnsupportedOs),
        error_message: (!is_read).then(|| NOTHING_READ.to_string()),
        presented_identity: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_linux_proc_df_ps_and_systemd_sections_with_cpu_deltas() {
        let stdout = "\
===ONEUPTIME_SECTION:UNAME===
Linux
x86_64
6.8.0-45-generic
===ONEUPTIME_SECTION:HOSTNAME===
web-01.internal
===ONEUPTIME_SECTION:IPS===
10.0.1.5 127.0.0.1 fe80::1 ::1
===ONEUPTIME_SECTION:OS_RELEASE===
PRETTY_NAME=\"Ubuntu 24.04.1 LTS\"
VERSION_ID=\"24.04\"
===ONEUPTIME_SECTION:NPROC===
4
===ONEUPTIME_SECTION:PROC_STAT===
cpu  200 10 100 690 20 5 5 10
===ONEUPTIME_SECTION:PROC_MEMINFO===
MemTotal:       8000000 kB
MemFree:        2000000 kB
Buffers:         500000 kB
Cached:         1500000 kB
SReclaimable:    250000 kB
SUnreclaim:      250000 kB
SwapTotal:      2000000 kB
SwapFree:       1500000 kB
===ONEUPTIME_SECTION:PROC_LOADAVG===
1.25 0.90 0.75 2/300 1234
===ONEUPTIME_SECTION:PROC_UPTIME===
86400.50 300000.00
===ONEUPTIME_SECTION:DF_BYTES===
Filesystem Type 1B-blocks Used Available Capacity Mounted on
/dev/sda1 ext4 100000000000 40000000000 60000000000 40% /
tmpfs tmpfs 1000000000 1000 999999000 1% /run
===ONEUPTIME_SECTION:DF_INODES===
Filesystem Type Inodes IUsed IFree IUse% Mounted on
/dev/sda1 ext4 1000000 10000 990000 1% /
===ONEUPTIME_SECTION:PROC_NET_DEV===
Inter-|   Receive | Transmit
  lo: 100 1 0 0 0 0 0 0 100 1 0 0 0 0 0 0
  eth0: 50000 10 0 0 0 0 0 0 75000 10 0 0 0 0 0 0
===ONEUPTIME_SECTION:PROC_DISKSTATS===
   8 0 sda 1 0 200 0 1 0 400 0 0 0 0
   8 1 sda1 1 0 100 0 1 0 200 0 0 0 0
   7 0 loop0 1 0 10 0 1 0 10 0 0 0 0
   259 0 nvme0n1 1 0 300 0 1 0 600 0 0 0 0
   259 1 nvme0n1p1 1 0 50 0 1 0 50 0 0 0 0
===ONEUPTIME_SECTION:PROC_STATES===
R
Ss
D
Z
===ONEUPTIME_SECTION:TOP_PROCESSES===
101 www-data 40.0 102400 nginx nginx: worker process
===ONEUPTIME_SECTION:SYSTEMD_UNITS===
nginx.service loaded active running A high performance web server
cron.service loaded failed failed Regular background program
";
        let prev = RawCpuCounters {
            user: 100.0,
            nice: 10.0,
            system: 50.0,
            idle: 640.0,
            iowait: 20.0,
            irq: 5.0,
            softirq: 5.0,
            steal: 10.0,
        };
        let parsed = parse_ssh_probe_output(
            stdout,
            "web-01",
            1_700_000_000_000,
            Some(prev),
            Some(1_699_999_000_000),
            &HostCollectionOptions::default(),
        );
        // Delta ticks: user +100, system +50, idle +50 => total 200 -> user=0.5, system=0.25, idle=0.25
        let cpu = parsed
            .snapshot
            .cpu_utilization
            .as_ref()
            .unwrap_or_else(|| unreachable!());
        assert!((cpu.user - 0.5).abs() < 1e-6);
        assert!((cpu.system - 0.25).abs() < 1e-6);
        assert!((cpu.idle - 0.25).abs() < 1e-6);
        assert_eq!(parsed.summary.cpu_percent, Some(75.0));
        assert_eq!(parsed.summary.hostname.as_deref(), Some("web-01.internal"));
        assert_eq!(parsed.summary.cpu_cores, Some(4));
        assert_eq!(parsed.snapshot.filesystems.len(), 1);
        assert_eq!(parsed.snapshot.filesystems[0].inodes_used, Some(10000.0));
        assert_eq!(parsed.snapshot.network_interfaces.len(), 1);
        assert_eq!(parsed.snapshot.network_interfaces[0].device, "eth0");
        assert_eq!(parsed.snapshot.disks.len(), 2);
        assert_eq!(parsed.snapshot.disks[0].device, "sda");
        assert_eq!(parsed.snapshot.disks[1].device, "nvme0n1");
        assert_eq!(parsed.snapshot.systemd_units.len(), 2);
        assert_eq!(parsed.snapshot.processes.len(), 1);
        assert!((parsed.snapshot.processes[0].cpu_utilization.unwrap_or(0.0) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn ssh_error_classifiers_cover_all_io_and_russh_error_categories() {
        for (kind, expected_code) in [
            (ErrorKind::TimedOut, HostCollectionErrorCode::Timeout),
            (
                ErrorKind::ConnectionRefused,
                HostCollectionErrorCode::Unreachable,
            ),
            (
                ErrorKind::ConnectionReset,
                HostCollectionErrorCode::Unreachable,
            ),
            (
                ErrorKind::UnexpectedEof,
                HostCollectionErrorCode::Unreachable,
            ),
            (
                ErrorKind::HostUnreachable,
                HostCollectionErrorCode::Unreachable,
            ),
            (
                ErrorKind::NetworkUnreachable,
                HostCollectionErrorCode::Unreachable,
            ),
            (ErrorKind::Other, HostCollectionErrorCode::Unreachable),
        ] {
            let (code, msg) = classify_ssh_io_error(&std::io::Error::new(kind, "io boom"));
            assert_eq!(code, expected_code);
            assert!(!msg.is_empty());
        }

        let r_auth = classify_russh_error(&russh::Error::NotAuthenticated);
        assert_eq!(r_auth.0, HostCollectionErrorCode::AuthenticationFailed);
        let r_to = classify_russh_error(&russh::Error::IO(std::io::Error::new(
            ErrorKind::TimedOut,
            "connection timed out",
        )));
        assert_eq!(r_to.0, HostCollectionErrorCode::Timeout);
        let r_ref = classify_russh_error(&russh::Error::IO(std::io::Error::new(
            ErrorKind::ConnectionRefused,
            "connection refused",
        )));
        assert_eq!(r_ref.0, HostCollectionErrorCode::Unreachable);
        let r_proto = classify_russh_error(&russh::Error::Disconnect);
        assert_eq!(r_proto.0, HostCollectionErrorCode::ProtocolError);
        // Two sides without a key exchange in common: the login was never tried.
        for (error, words) in [
            (russh::Error::Kex, "Key exchange failed"),
            (russh::Error::KexInit, "Key exchange init failed"),
            (russh::Error::PacketAuth, "Wrong packet authentication code"),
        ] {
            let expected = (HostCollectionErrorCode::ProtocolError, words.to_string());
            assert_eq!(classify_russh_error(&error), expected);
        }
        let r_silent = classify_russh_error(&russh::Error::KeepaliveTimeout);
        assert_eq!(r_silent.0, HostCollectionErrorCode::Timeout);

        let mapped = transport_error_to_ssh_result(HostTransportError::Timeout("slow".into()));
        assert_eq!(mapped.error_code, Some(HostCollectionErrorCode::Timeout));
    }
}
