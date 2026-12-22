//! Cross-platform (macOS, FreeBSD, OpenBSD, Windows) parsers and LinuxMetricsReader.

use super::*;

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

/// Raw cumulative CPU tick counters parsed from FreeBSD/OpenBSD `sysctl -n kern.cp_time`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BsdCpuTicks {
    /// User ticks.
    pub user: u64,
    /// Nice ticks.
    pub nice: u64,
    /// System (plus OpenBSD spin) ticks.
    pub sys: u64,
    /// Interrupt ticks.
    pub intr: u64,
    /// Idle ticks.
    pub idle: u64,
}

/// Parses FreeBSD (5 space-separated counters: `user nice sys intr idle`) or OpenBSD
/// (5 or 6 comma-separated counters: `user,nice,sys,spin,intr,idle`) `kern.cp_time` output
/// into [`BsdCpuTicks`].
pub fn parse_bsd_cp_time_ticks(content: &str) -> Option<BsdCpuTicks> {
    let vals: Vec<u64> = content
        .trim()
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    match vals.as_slice() {
        [user, nice, sys, intr, idle] => Some(BsdCpuTicks {
            user: *user,
            nice: *nice,
            sys: *sys,
            intr: *intr,
            idle: *idle,
        }),
        [user, nice, sys, spin, intr, idle] => Some(BsdCpuTicks {
            user: *user,
            nice: *nice,
            sys: sys.saturating_add(*spin),
            intr: *intr,
            idle: *idle,
        }),
        _ => None,
    }
}

fn bsd_cpu_metrics_from_counts(ticks: BsdCpuTicks, cores: usize) -> Option<CpuMetrics> {
    let total = ticks
        .user
        .saturating_add(ticks.nice)
        .saturating_add(ticks.sys)
        .saturating_add(ticks.intr)
        .saturating_add(ticks.idle);
    if total == 0 {
        return None;
    }
    let total_f = total as f64;
    let pct = |v: u64| (v as f64 / total_f) * 100.0;
    let idle_pct = pct(ticks.idle);
    let used_pct = (100.0 - idle_pct).clamp(0.0, 100.0);
    Some(CpuMetrics {
        percent_used: used_pct,
        cores: cores.max(1),
        time_user_percent: pct(ticks.user),
        time_nice_percent: pct(ticks.nice),
        time_system_percent: pct(ticks.sys),
        time_irq_percent: pct(ticks.intr),
        time_idle_percent: idle_pct,
        ..CpuMetrics::default()
    })
}

/// Computes interval [`CpuMetrics`] from the delta between two FreeBSD/OpenBSD
/// `kern.cp_time` snapshots (matching Go `cpu.go:cpuTimeSharesBetween`). Returns `None`
/// if any counter moved backwards (reset) or no ticks elapsed.
pub fn bsd_cpu_metrics_from_delta(
    prev: BsdCpuTicks,
    curr: BsdCpuTicks,
    cores: usize,
) -> Option<CpuMetrics> {
    let delta = BsdCpuTicks {
        user: curr.user.checked_sub(prev.user)?,
        nice: curr.nice.checked_sub(prev.nice)?,
        sys: curr.sys.checked_sub(prev.sys)?,
        intr: curr.intr.checked_sub(prev.intr)?,
        idle: curr.idle.checked_sub(prev.idle)?,
    };
    bsd_cpu_metrics_from_counts(delta, cores)
}

/// Stateful delta tracker for FreeBSD/OpenBSD `sysctl -n kern.cp_time` so repeated
/// 30s ticks report interval CPU utilization rather than lifetime since-boot averages.
#[derive(Debug, Default)]
pub struct BsdCpuDeltaTracker {
    prev: Mutex<Option<BsdCpuTicks>>,
}

impl BsdCpuDeltaTracker {
    /// Creates an unprimed delta tracker.
    pub const fn new() -> Self {
        Self {
            prev: Mutex::new(None),
        }
    }

    /// Records `content` and returns interval delta [`CpuMetrics`] when a prior monotonic
    /// sample exists, falling back to cumulative ratios on the initial sample or counter reset.
    pub fn sample(&self, content: &str, cores: usize) -> Option<CpuMetrics> {
        let curr = parse_bsd_cp_time_ticks(content)?;
        let prev = {
            let mut guard = self.prev.lock();
            guard.replace(curr)
        };
        if let Some(prev_ticks) = prev {
            if let Some(delta_metrics) = bsd_cpu_metrics_from_delta(prev_ticks, curr, cores) {
                return Some(delta_metrics);
            }
        }
        bsd_cpu_metrics_from_counts(curr, cores)
    }
}

/// Parses FreeBSD or OpenBSD `sysctl -n kern.cp_time` output into [`CpuMetrics`].
///
/// FreeBSD emits 5 space-separated tick counters (`user nice sys intr idle`).
/// OpenBSD emits 5 or 6 comma-separated tick counters (`user,nice,sys,spin,intr,idle`
/// or `user,nice,sys,intr,idle`).
pub fn parse_bsd_cp_time(content: &str, cores: usize) -> Option<CpuMetrics> {
    let ticks = parse_bsd_cp_time_ticks(content)?;
    bsd_cpu_metrics_from_counts(ticks, cores)
}

/// Parses macOS, FreeBSD, or OpenBSD `netstat -ibn` output into [`NetworkMetrics`],
/// reading only link-layer (`<Link#...>` / `Link`) rows, skipping virtual interfaces
/// ([`is_virtual_interface`]) and zero-traffic interfaces (matching Go `networkMetricsFrom`).
pub fn parse_bsd_netstat_interfaces(content: &str) -> NetworkMetrics {
    let mut metrics = NetworkMetrics::default();
    let mut seen = HashSet::new();
    let mut lines = content.lines();
    let Some(header_line) = lines.find(|l| !l.trim().is_empty()) else {
        return metrics;
    };
    let headers: Vec<&str> = header_line.split_whitespace().collect();
    let col_idx = |name: &str| headers.iter().position(|h| h.eq_ignore_ascii_case(name));
    let ipkts_col = col_idx("Ipkts");
    let ierrs_col = col_idx("Ierrs");
    let idrop_col = col_idx("Idrop");
    let ibytes_col = col_idx("Ibytes");
    let opkts_col = col_idx("Opkts");
    let oerrs_col = col_idx("Oerrs");
    let obytes_col = col_idx("Obytes");
    let drop_col = col_idx("Drop");
    if ibytes_col.is_none() && obytes_col.is_none() {
        return metrics;
    }

    for line in lines {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 4 {
            continue;
        }
        // Only link-layer rows carry interface-wide byte/packet counters without double-counting
        // per-IPv4/IPv6 address aliases.
        if !fields[2].starts_with("<Link") && !fields[2].eq_ignore_ascii_case("Link") {
            continue;
        }
        // When an interface has no link-layer address (e.g. utun/lo/tun), `netstat -ibn` leaves
        // the `Address` column blank, shifting all subsequent columns left by 1.
        let shift = if fields.len() + 1 == headers.len() {
            1usize
        } else {
            0usize
        };
        let read_u64 = |col: Option<usize>| -> u64 {
            col.and_then(|idx| idx.checked_sub(shift))
                .and_then(|idx| fields.get(idx))
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(0)
        };

        let iface_name = fields[0].trim_end_matches('*');
        if iface_name.is_empty()
            || is_virtual_interface(iface_name)
            || !seen.insert(iface_name.to_string())
        {
            continue;
        }
        let bytes_received = read_u64(ibytes_col);
        let bytes_sent = read_u64(obytes_col);
        let packets_received = read_u64(ipkts_col);
        let packets_sent = read_u64(opkts_col);
        if bytes_received == 0 && bytes_sent == 0 && packets_received == 0 && packets_sent == 0 {
            continue;
        }
        let errors_in = read_u64(ierrs_col);
        let errors_out = read_u64(oerrs_col);
        let drops_in = read_u64(idrop_col);
        let drops_out = read_u64(drop_col);

        metrics.total_bytes_received = metrics.total_bytes_received.saturating_add(bytes_received);
        metrics.total_bytes_sent = metrics.total_bytes_sent.saturating_add(bytes_sent);
        metrics.total_packets_received = metrics
            .total_packets_received
            .saturating_add(packets_received);
        metrics.total_packets_sent = metrics.total_packets_sent.saturating_add(packets_sent);
        metrics.interfaces.push(NetworkInterfaceMetrics {
            interface_name: iface_name.to_string(),
            bytes_received,
            bytes_sent,
            packets_received,
            packets_sent,
            errors_in,
            errors_out,
            drops_in,
            drops_out,
        });
    }
    metrics
}

/// Parses macOS, FreeBSD, or OpenBSD `netstat -an` output into
/// `(connections_total, connections_established, connections_listen)`.
pub fn parse_bsd_netstat_sockets(content: &str) -> (i32, i32, i32) {
    let mut total = 0i32;
    let mut established = 0i32;
    let mut listen = 0i32;
    for line in content.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let Some(proto) = fields.first() else {
            continue;
        };
        let lower = proto.to_ascii_lowercase();
        if lower.starts_with("tcp") {
            total = total.saturating_add(1);
            if let Some(state) = fields.last() {
                if state.eq_ignore_ascii_case("ESTABLISHED") {
                    established = established.saturating_add(1);
                } else if state.eq_ignore_ascii_case("LISTEN") {
                    listen = listen.saturating_add(1);
                }
            }
        } else if lower.starts_with("udp") {
            total = total.saturating_add(1);
        }
    }
    (total, established, listen)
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
pub(super) fn parse_bsd_human_bytes(token: &str) -> Option<u64> {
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
/// or macOS (`"{ sec = 1700000000, usec = 12345 } ..."`) `sysctl -n kern.boottime` into
/// `(boot_time_secs, uptime_seconds)`.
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

/// Normalizes a raw host identifier (e.g. FreeBSD `/etc/hostid`, `sysctl -n kern.hostuuid`,
/// OpenBSD `sysctl -n hw.uuid`, or Windows `MachineGuid`), returning `None` for empty strings
/// or placeholder all-zero UUIDs.
pub fn parse_host_id_text(content: &str) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed == "00000000-0000-0000-0000-000000000000" {
        return None;
    }
    Some(trimmed.to_string())
}

/// Parses macOS `ioreg -rd1 -c IOPlatformExpertDevice` output and extracts the
/// `IOPlatformUUID` value (stable hardware host identifier matching `gopsutil` on Darwin).
pub fn parse_macos_platform_uuid(content: &str) -> Option<String> {
    for line in content.lines() {
        if !line.contains("IOPlatformUUID") {
            continue;
        }
        let Some((_, raw_val)) = line.split_once('=') else {
            continue;
        };
        let cleaned = raw_val.trim().trim_matches('"').trim();
        if let Some(id) = parse_host_id_text(cleaned) {
            return Some(id);
        }
    }
    None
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
///
/// Tolerates a leading UTF-8 BOM, surrounding whitespace, or leading PowerShell
/// diagnostic lines before the JSON object, and accepts either a JSON array or a
/// single JSON object for `disks` / `processes` (PowerShell `ConvertTo-Json`
/// single-item unrolling).
pub fn parse_windows_cim_snapshot(
    content: &str,
) -> Option<(String, BasicInfrastructureMetrics, Vec<ServerProcess>)> {
    let trimmed = content.trim().trim_start_matches('\u{feff}').trim();
    let val: serde_json::Value = serde_json::from_str(trimmed).ok().or_else(|| {
        trimmed
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| line.starts_with('{') && line.ends_with('}'))
            .and_then(|line| serde_json::from_str(line).ok())
    })?;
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
    fn value_items(v: &serde_json::Value) -> Vec<&serde_json::Value> {
        match v {
            serde_json::Value::Array(arr) => arr.iter().collect(),
            serde_json::Value::Object(_) => vec![v],
            _ => Vec::new(),
        }
    }
    let disk_metrics = val.get("disks").and_then(|d| {
        let items = value_items(d);
        if items.is_empty() && !d.is_array() {
            return None;
        }
        Some(
            items
                .into_iter()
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
                .collect::<Vec<_>>(),
        )
    });
    let total_mem = memory_metrics.as_ref().map_or(0, |m| m.total);
    let processes: Vec<ServerProcess> = val
        .get("processes")
        .map(|p| {
            value_items(p)
                .into_iter()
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
    let network_metrics = val.get("network").and_then(|n| {
        if !n.is_object() {
            return None;
        }
        let mut net = NetworkMetrics {
            connections_established: n
                .get("connectionsEstablished")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                .clamp(0, i64::from(i32::MAX)) as i32,
            connections_listen: n
                .get("connectionsListen")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                .clamp(0, i64::from(i32::MAX)) as i32,
            connections_total: n
                .get("connectionsTotal")
                .and_then(|v| v.as_i64())
                .unwrap_or(0)
                .clamp(0, i64::from(i32::MAX)) as i32,
            ..NetworkMetrics::default()
        };
        if let Some(ifaces) = n.get("interfaces") {
            for item in value_items(ifaces) {
                let name = item
                    .get("interfaceName")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or_default();
                if name.is_empty() || is_virtual_interface(name) {
                    continue;
                }
                let bytes_received = item
                    .get("bytesReceived")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let bytes_sent = item.get("bytesSent").and_then(|v| v.as_u64()).unwrap_or(0);
                let packets_received = item
                    .get("packetsReceived")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let packets_sent = item
                    .get("packetsSent")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if bytes_received == 0
                    && bytes_sent == 0
                    && packets_received == 0
                    && packets_sent == 0
                {
                    continue;
                }
                net.total_bytes_received = net.total_bytes_received.saturating_add(bytes_received);
                net.total_bytes_sent = net.total_bytes_sent.saturating_add(bytes_sent);
                net.total_packets_received =
                    net.total_packets_received.saturating_add(packets_received);
                net.total_packets_sent = net.total_packets_sent.saturating_add(packets_sent);
                net.interfaces.push(NetworkInterfaceMetrics {
                    interface_name: name.to_string(),
                    bytes_received,
                    bytes_sent,
                    packets_received,
                    packets_sent,
                    errors_in: item.get("errorsIn").and_then(|v| v.as_u64()).unwrap_or(0),
                    errors_out: item.get("errorsOut").and_then(|v| v.as_u64()).unwrap_or(0),
                    drops_in: item.get("dropsIn").and_then(|v| v.as_u64()).unwrap_or(0),
                    drops_out: item.get("dropsOut").and_then(|v| v.as_u64()).unwrap_or(0),
                });
            }
        }
        Some(net)
    });
    let num_processes = val
        .get("totalProcessCount")
        .and_then(|v| v.as_u64())
        .unwrap_or(processes.len() as u64);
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
        boot_time: val.get("bootTime").and_then(|v| v.as_u64()).unwrap_or(0),
        host_id: val
            .get("hostId")
            .and_then(|v| v.as_str())
            .and_then(parse_host_id_text)
            .unwrap_or_default(),
        virtualization_system: String::new(),
        virtualization_role: String::new(),
        num_processes,
    });
    Some((
        hostname,
        BasicInfrastructureMetrics {
            cpu_metrics,
            memory_metrics,
            disk_metrics,
            network_metrics,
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
pub(super) struct ProcessCpuReading {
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
