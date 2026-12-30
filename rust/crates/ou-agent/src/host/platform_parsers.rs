//! What Linux's `/proc` says, and what the reports of all systems share.

use super::*;
use std::time::SystemTime;

/// Parses `stat -f -c '%S %b %f %a'` output (`frsize`, `blocks`, `bfree`, `bavail`)
/// into `(total, free, used, percent_used, percent_free)`.
pub fn parse_statfs_line(line: &str) -> Option<(u64, u64, u64, f64, f64)> {
    let nums: Vec<u64> = line
        .split_whitespace()
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    match nums.as_slice() {
        [frsize, blocks, bfree, bavail, ..] => Some(disk_usage(*frsize, *blocks, *bfree, *bavail)),
        _ => None,
    }
}

/// Size, free and used bytes of a file system and its used and free share in percent, from what `statfs` says of it.
/// What the system keeps back for itself is neither used nor free, as `df` counts it.
pub(super) fn disk_usage(
    block_size: u64,
    blocks: u64,
    free_blocks: u64,
    available_blocks: u64,
) -> (u64, u64, u64, f64, f64) {
    let total = blocks.saturating_mul(block_size);
    let free = available_blocks.saturating_mul(block_size);
    let used = blocks
        .saturating_sub(free_blocks)
        .saturating_mul(block_size);
    let usable = used.saturating_add(free);
    let (percent_used, percent_free) = if usable > 0 {
        let pu = (used as f64 / usable as f64) * 100.0;
        (pu, 100.0 - pu)
    } else {
        (0.0, 0.0)
    };
    (total, free, used, percent_used, percent_free)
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
pub(super) struct ProcessCpuReading {
    create_time_ms: i64,
    cpu_seconds: f64,
    at: Instant,
}

/// How long static Linux host facts (`os-release`, kernel version, `machine-id`,
/// virtualization) are cached before being re-read (`#12465`, `#21313`).
pub const LINUX_HOST_FACTS_MAX_AGE: Duration = Duration::from_secs(60 * 60);

#[derive(Debug, Clone)]
struct StaticLinuxHostFacts {
    platform: String,
    platform_family: String,
    platform_version: String,
    kernel_version: String,
    host_id: String,
    virtualization_system: String,
    virtualization_role: String,
}

#[derive(Debug, Clone)]
struct CachedLinuxHostFacts {
    facts: StaticLinuxHostFacts,
    read_at: Instant,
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
    cached_host_facts: Mutex<Option<CachedLinuxHostFacts>>,
    passwd_cache: Mutex<CachedPasswd>,
}

#[derive(Debug)]
struct CachedPasswd {
    stamp: Option<(Option<SystemTime>, u64)>,
    users: HashMap<u32, String>,
}

fn passwd_file_stamp(path: &Path) -> Option<(Option<SystemTime>, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok(), meta.len()))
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
        let passwd_path = etc_path.join("passwd");
        let stamp = passwd_file_stamp(&passwd_path);
        let users = fs::read(&passwd_path)
            .map(|bytes| parse_etc_passwd(&String::from_utf8_lossy(&bytes)))
            .unwrap_or_default();
        Self {
            proc_root: proc_path,
            etc_root: etc_path,
            clock_ticks_per_sec,
            page_size,
            prev_cpu: Mutex::new(None),
            prev_procs: Mutex::new(HashMap::new()),
            cached_host_facts: Mutex::new(None),
            passwd_cache: Mutex::new(CachedPasswd { stamp, users }),
        }
    }

    /// Resolves a numeric UID to a username, reloading `/etc/passwd` when an unknown UID is
    /// seen and the file has changed since it was last read.
    fn lookup_username(&self, uid: u32) -> Option<String> {
        let mut cache = self.passwd_cache.lock();
        if let Some(name) = cache.users.get(&uid) {
            return Some(name.clone());
        }
        let passwd_path = self.etc_root.join("passwd");
        let current_stamp = passwd_file_stamp(&passwd_path);
        if current_stamp != cache.stamp {
            if let Ok(bytes) = fs::read(&passwd_path) {
                cache.users = parse_etc_passwd(&String::from_utf8_lossy(&bytes));
                cache.stamp = current_stamp;
            }
        }
        cache.users.get(&uid).cloned()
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

    fn read_static_host_facts(&self) -> StaticLinuxHostFacts {
        let (platform, platform_family, platform_version) =
            fs::read_to_string(self.etc_root.join("os-release"))
                .map(|c| parse_os_release(&c))
                .unwrap_or_default();
        let kernel_version = fs::read_to_string(self.proc_root.join("sys/kernel/osrelease"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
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
        StaticLinuxHostFacts {
            platform,
            platform_family,
            platform_version,
            kernel_version,
            host_id,
            virtualization_system,
            virtualization_role,
        }
    }

    fn static_host_facts_at(&self, now: Instant) -> StaticLinuxHostFacts {
        if let Some(cached) = self.cached_host_facts.lock().as_ref() {
            if now.saturating_duration_since(cached.read_at) < LINUX_HOST_FACTS_MAX_AGE {
                return cached.facts.clone();
            }
        }
        let facts = self.read_static_host_facts();
        *self.cached_host_facts.lock() = Some(CachedLinuxHostFacts {
            facts: facts.clone(),
            read_at: now,
        });
        facts
    }

    /// Reads host identity and uptime metadata, reusing static host facts for
    /// [`LINUX_HOST_FACTS_MAX_AGE`] while refreshing uptime and process count on every tick.
    pub fn read_host(&self, num_processes: u64) -> HostMetrics {
        self.read_host_at(num_processes, Instant::now())
    }

    pub(super) fn read_host_at(&self, num_processes: u64, now: Instant) -> HostMetrics {
        let StaticLinuxHostFacts {
            platform,
            platform_family,
            platform_version,
            kernel_version,
            host_id,
            virtualization_system,
            virtualization_role,
        } = self.static_host_facts_at(now);
        let uptime_seconds = fs::read_to_string(self.proc_root.join("uptime"))
            .ok()
            .and_then(|s| parse_proc_uptime(&s))
            .unwrap_or(0);
        let boot_time = self.prev_cpu.lock().as_ref().map_or(0, |s| s.boot_time);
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
    ///
    /// Pass 1 reads only `/proc/<pid>/stat` for every running PID so ranking and total process
    /// count cost one file read per process; `/proc/<pid>/cmdline` and `/proc/<pid>/status` are
    /// read only for the top-N reported processes and watched-filter candidates (`#21312`).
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
        let mut ranked: Vec<RankedLinuxProcess> = Vec::new();
        let mut total_listed = 0u64;

        {
            let mut prev_map = self.prev_procs.lock();
            let mut next_readings = HashMap::new();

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
                // Linux truncates /proc/<pid>/stat comm at 15 bytes, which can cut a multi-byte
                // UTF-8 character in half; read raw bytes and decode lossily so the process is
                // not silently skipped.
                let Ok(stat_bytes) = fs::read(pid_dir.join("stat")) else {
                    continue;
                };
                let stat_raw = String::from_utf8_lossy(&stat_bytes);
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
                ranked.push(RankedLinuxProcess {
                    pid,
                    pid_dir,
                    comm: stat.comm,
                    state: stat.state,
                    threads: stat.threads,
                    create_time_ms,
                    cpu_percent,
                    memory_bytes,
                    memory_percent,
                });
            }

            *prev_map = next_readings;
        }

        if ranked.is_empty() {
            return (None, total_listed);
        }

        ranked.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });

        let selected = self.enrich_top_and_watched_processes(ranked, watched, max_reported);
        (Some(selected), total_listed)
    }

    fn enrich_top_and_watched_processes(
        &self,
        ranked: Vec<RankedLinuxProcess>,
        watched: Option<&WatchedProcesses>,
        max_reported: usize,
    ) -> Vec<ServerProcess> {
        let cap = if max_reported == 0 {
            ranked.len()
        } else {
            max_reported.min(ranked.len())
        };
        let mut iter = ranked.into_iter();
        let mut selected: Vec<ServerProcess> = iter
            .by_ref()
            .take(cap)
            .map(|proc| self.enrich_linux_process(proc))
            .collect();

        let Some(watch) = watched else {
            return selected;
        };

        let mut names: HashSet<String> = watch
            .names
            .iter()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        let mut commands: HashSet<String> = watch
            .commands
            .iter()
            .map(|v| v.trim().to_lowercase())
            .filter(|v| !v.is_empty())
            .collect();
        let mut pids: HashSet<String> = watch
            .pids
            .iter()
            .map(|v| v.trim().to_string())
            .filter(|v| !v.is_empty())
            .collect();

        for p in &selected {
            names.remove(&p.name.trim().to_lowercase());
            commands.remove(&p.command.trim().to_lowercase());
            pids.remove(&p.pid.to_string());
        }

        for cand in iter {
            if names.is_empty() && commands.is_empty() && pids.is_empty() {
                break;
            }
            let pid_str = cand.pid.to_string();
            let pid_hit = pids.contains(&pid_str);
            let comm_key = cand.comm.trim().to_lowercase();
            let comm_truncated =
                cand.comm.len() >= LINUX_TASK_COMM_TRUNCATED_LEN || cand.comm.ends_with('\u{FFFD}');
            let short_name_hit = !comm_truncated && names.contains(&comm_key);
            let needs_cmdline_for_name = comm_truncated
                && !names.is_empty()
                && (!cand.comm.is_ascii()
                    || names.iter().any(|wanted| wanted.starts_with(&comm_key)));
            if !pid_hit && !short_name_hit && commands.is_empty() && !needs_cmdline_for_name {
                continue;
            }

            let raw_cmdline = fs::read(cand.pid_dir.join("cmdline")).ok();
            let name = resolve_process_name(&cand.comm, raw_cmdline.as_deref());
            let command = format_linux_cmdline(raw_cmdline.as_deref());

            let mut matched = false;
            if pids.remove(&pid_str) {
                matched = true;
            }
            if names.remove(&name.trim().to_lowercase()) {
                matched = true;
            }
            if commands.remove(&command.trim().to_lowercase()) {
                matched = true;
            }
            if matched {
                selected.push(self.finish_linux_process(cand, name, command));
            }
        }

        selected
    }

    fn enrich_linux_process(&self, proc: RankedLinuxProcess) -> ServerProcess {
        let raw_cmdline = fs::read(proc.pid_dir.join("cmdline")).ok();
        let name = resolve_process_name(&proc.comm, raw_cmdline.as_deref());
        let command = format_linux_cmdline(raw_cmdline.as_deref());
        self.finish_linux_process(proc, name, command)
    }

    fn finish_linux_process(
        &self,
        proc: RankedLinuxProcess,
        name: String,
        command: String,
    ) -> ServerProcess {
        let username = fs::read(proc.pid_dir.join("status"))
            .ok()
            .and_then(|bytes| {
                let text = String::from_utf8_lossy(&bytes);
                parse_proc_status_uid(&text)
            })
            .and_then(|uid| self.lookup_username(uid))
            .unwrap_or_default();
        ServerProcess {
            pid: proc.pid,
            name,
            command,
            cpu_percent: proc.cpu_percent,
            memory_bytes: proc.memory_bytes,
            memory_percent: proc.memory_percent,
            status: linux_process_state_word(proc.state),
            threads: proc.threads,
            create_time_ms: proc.create_time_ms,
            username,
        }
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

/// Linux `/proc/<pid>/stat` `comm` length at which the kernel truncates the executable name
/// (`TASK_COMM_LEN - 1` = 15 bytes).
const LINUX_TASK_COMM_TRUNCATED_LEN: usize = 15;

/// Lightweight process record populated from `/proc/<pid>/stat` alone during pass 1 of a Linux
/// process scan (`#21312`).
struct RankedLinuxProcess {
    pid: i32,
    pid_dir: PathBuf,
    comm: String,
    state: char,
    threads: i32,
    create_time_ms: i64,
    cpu_percent: f64,
    memory_bytes: u64,
    memory_percent: f32,
}

fn format_linux_cmdline(raw_cmdline: Option<&[u8]>) -> String {
    raw_cmdline
        .map(|bytes| {
            let decoded = String::from_utf8_lossy(bytes);
            let joined = decoded.split('\0').collect::<Vec<_>>().join(" ");
            let text = joined.trim();
            truncate_utf8_bytes(text, MAX_PROCESS_CMDLINE_BYTES).to_string()
        })
        .unwrap_or_default()
}

/// Linux `/proc/<pid>/stat` `comm` is capped at `TASK_COMM_LEN - 1` (15 bytes).
/// When `comm` hits that 15-byte truncation boundary (e.g. `prometheus-node` for
/// `prometheus-node-exporter`), recover the full executable basename from
/// `/proc/<pid>/cmdline` `argv[0]` (or `argv[1]` for interpreted scripts) when
/// it starts with `comm` (`#14430` #4).
pub fn resolve_process_name(comm: &str, raw_cmdline: Option<&[u8]>) -> String {
    let is_truncated = comm.len() >= LINUX_TASK_COMM_TRUNCATED_LEN || comm.ends_with('\u{FFFD}');
    if !is_truncated {
        return comm.to_string();
    }
    let Some(bytes) = raw_cmdline else {
        return comm.to_string();
    };
    // Drop a trailing replacement character from a mid-character 15-byte cut so argv[0]/argv[1]
    // can match the intact prefix and recover the full process name.
    let match_prefix = comm.trim_end_matches('\u{FFFD}');
    if match_prefix.is_empty() {
        return comm.to_string();
    }
    for raw_arg in bytes.split(|&b| b == 0).filter(|s| !s.is_empty()).take(2) {
        let argument = String::from_utf8_lossy(raw_arg);
        if let Some(name) = name_in_argument(&argument, match_prefix) {
            return name.to_string();
        }
    }
    comm.to_string()
}

/// The program an argument names, without its path, when it begins with `kept`, what the process table kept of a long
/// name. The name can have blanks. A process that rewrites its title has its options there as well, which are no part
/// of the name.
pub(super) fn name_in_argument<'a>(argument: &'a str, kept: &str) -> Option<&'a str> {
    let before = |end: &str| argument.split_once(end).map_or(argument, |(path, _)| path);
    [before(" -"), argument, before(" ")]
        .into_iter()
        .map(|path| path.rsplit('/').next().unwrap_or(path))
        .find(|name| name.starts_with(kept))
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
        names.remove(&p.name.trim().to_lowercase());
        commands.remove(&p.command.trim().to_lowercase());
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
        if names.remove(&p.name.trim().to_lowercase()) {
            matched = true;
        }
        if commands.remove(&p.command.trim().to_lowercase()) {
            matched = true;
        }
        if matched {
            top.push(p);
        }
    }
    top
}
