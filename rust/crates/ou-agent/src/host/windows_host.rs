//! The report of a Windows server, made from what `windows_answers` asks Windows.

use super::shared::{
    assemble, network_metrics, parse_host_id, percent_of, CpuReading, ProblemLog, Sender,
};
use super::*;

/// What Windows told for a report. What it did not tell is missing here, and is left out of the report.
#[derive(Debug, Default)]
pub(super) struct Answers {
    /// In full: `COMPUTERNAME` has 15 letters of it, in capitals.
    pub(super) hostname: String,
    pub(super) machine_id: String,
    pub(super) edition: Option<Edition>,
    pub(super) uptime: Duration,
    pub(super) processor_count: usize,
    pub(super) cpu_times: Option<CpuTimes>,
    pub(super) processors: Vec<Processor>,
    pub(super) memory: Option<Memory>,
    pub(super) page_files: Vec<PageFile>,
    pub(super) load: Option<LoadMetrics>,
    pub(super) mount_points: Vec<MountPoint>,
    pub(super) volumes: Option<Vec<Volume>>,
    pub(super) disk_counters: Vec<DiskCounters>,
    pub(super) processes: Vec<Process>,
    pub(super) command_lines: Vec<CommandLine>,
    /// The names of users by their SID.
    pub(super) users: HashMap<String, String>,
    pub(super) adapters: Option<Vec<Adapter>>,
    pub(super) shown_adapters: Vec<AdapterName>,
    pub(super) connections: Vec<Connection>,
    pub(super) udp_sockets: Vec<UdpSocket>,
}

/// What the registry says of the installed Windows.
#[derive(Debug, Clone, Default)]
pub(super) struct Edition {
    pub(super) product_name: String,
    pub(super) release: String,
    /// Major and minor version, build and revision.
    pub(super) version: [u32; 4],
    pub(super) product_type: String,
}

/// What all processors together did since Windows started, in units of 100 ns. The time of the kernel has the idle
/// time in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CpuTimes {
    pub(super) idle: u64,
    pub(super) kernel: u64,
    pub(super) user: u64,
}

/// `Win32_PerfRawData_Counters_ProcessorInformation`: what one processor did, in units of 100 ns. The name is
/// `GROUP,NUMBER`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Processor {
    name: String,
    percent_idle_time: u64,
    percent_interrupt_time: u64,
    #[serde(rename = "PercentDPCTime")]
    percent_dpc_time: u64,
    #[serde(rename = "Timestamp_Sys100NS")]
    timestamp: u64,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Memory {
    pub(super) total: u64,
    pub(super) available: u64,
}

/// `Win32_PageFileUsage`, in MiB.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct PageFile {
    allocated_base_size: u64,
    current_usage: u64,
}

/// A volume at a letter (`C:`), or at a folder, whose path ends in a backslash.
#[derive(Debug, Clone)]
pub(super) struct Volume {
    pub(super) path: String,
    pub(super) file_system: String,
    pub(super) total: u64,
    pub(super) free: u64,
}

/// `Win32_MountPoint`: a volume and where it is mounted, which is the root of a drive or a folder.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct MountPoint {
    /// `Win32_Directory.Name="C:\\Mounts\\Data"`.
    directory: String,
}

/// `Win32_PerfRawData_PerfDisk_LogicalDisk`: what was read and written since Windows started.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct DiskCounters {
    name: String,
    disk_read_bytes_persec: u64,
    disk_write_bytes_persec: u64,
    disk_reads_persec: u64,
    disk_writes_persec: u64,
}

#[derive(Debug, Clone, Default)]
pub(super) struct Process {
    pub(super) pid: u32,
    pub(super) name: String,
    pub(super) threads: u32,
    pub(super) started_ms: i64,
    pub(super) cpu_seconds: f64,
    pub(super) memory_bytes: u64,
    /// The SID of its user, empty when the agent may not ask for it.
    pub(super) user: String,
}

/// `Win32_Process`. A protected process hides its command line.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct CommandLine {
    process_id: u32,
    command_line: Option<String>,
}

/// `MSFT_NetAdapter`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct AdapterName {
    name: String,
}

/// `MSFT_NetAdapterStatisticsSettingData`. What the driver of an adapter does not count is missing.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Adapter {
    name: String,
    received_bytes: Option<u64>,
    sent_bytes: Option<u64>,
    received_unicast_packets: Option<u64>,
    received_multicast_packets: Option<u64>,
    received_broadcast_packets: Option<u64>,
    sent_unicast_packets: Option<u64>,
    sent_multicast_packets: Option<u64>,
    sent_broadcast_packets: Option<u64>,
    received_packet_errors: Option<u64>,
    outbound_packet_errors: Option<u64>,
    received_discarded_packets: Option<u64>,
    outbound_discarded_packets: Option<u64>,
}

/// `MSFT_NetTCPConnection`: a socket of TCP, with or without a connection.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct Connection {
    state: u8,
}

impl Connection {
    const LISTENING: u8 = 2;
    const ESTABLISHED: u8 = 5;
    /// It has a port and is not used yet.
    const BOUND: u8 = 100;
}

/// `MSFT_NetUDPEndpoint`.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct UdpSocket {}

/// What a report leaves for the next one.
#[derive(Default)]
struct Remembered {
    cpu_times: Option<CpuTimes>,
    processors: Vec<Processor>,
    processes: HashMap<i32, CpuReading>,
}

/// The Windows server the agent runs on.
#[derive(Default)]
pub(super) struct WindowsHost {
    remembered: Mutex<Remembered>,
    pub(super) problems: ProblemLog,
}

impl WindowsHost {
    /// Makes the report. `now` is the moment the processes were read at.
    pub(super) fn report(
        &self,
        sender: Sender<'_>,
        answers: &Answers,
        watched: Option<&WatchedProcesses>,
        now: Instant,
    ) -> ServerMonitorReport {
        let metrics = BasicInfrastructureMetrics {
            cpu_metrics: self.cpu(answers),
            memory_metrics: memory(answers),
            disk_metrics: disks(answers),
            network_metrics: network(answers),
            load_metrics: answers.load.clone(),
            host_metrics: Some(host(answers, sender.clock)),
        };
        assemble(
            sender,
            Some(&answers.hostname),
            metrics,
            self.processes(answers, now),
            watched,
            &self.problems,
        )
    }

    /// The usage since the last report. That of all processors together needs no performance counters, which are
    /// broken on some servers. That of each processor and the time of interrupts come from them.
    pub(super) fn cpu(&self, answers: &Answers) -> Option<CpuMetrics> {
        let now = answers.cpu_times?;
        let mut remembered = self.remembered.lock();
        let earlier = remembered.cpu_times.replace(now);
        let earlier_processors =
            std::mem::replace(&mut remembered.processors, answers.processors.clone());
        drop(remembered);
        let earlier = earlier?;
        let idle = now.idle.checked_sub(earlier.idle)?;
        let user = now.user.checked_sub(earlier.user)?;
        let system = now.kernel.checked_sub(earlier.kernel)?.checked_sub(idle)?;
        let total = idle + user + system;
        if total == 0 {
            return None;
        }
        let each = processor_shares(&earlier_processors, &answers.processors);
        let average = |share: fn(&ProcessorShare) -> f64| {
            each.iter().map(share).sum::<f64>() / each.len().max(1) as f64
        };
        // Windows counts them as time of the kernel.
        let system_percent = percent_of(system, total);
        let irq = average(|one| one.interrupts).min(system_percent);
        let soft_irq = average(|one| one.deferred_calls).min(system_percent - irq);
        Some(CpuMetrics {
            percent_used: percent_of(user + system, total),
            // Of more than 64 processors, Windows tells a program only those of its own group.
            cores: answers.processor_count.max(each.len()),
            time_user_percent: percent_of(user, total),
            time_system_percent: system_percent - irq - soft_irq,
            time_idle_percent: percent_of(idle, total),
            time_irq_percent: irq,
            time_soft_irq_percent: soft_irq,
            per_core_percent: each.iter().map(|one| one.busy).collect(),
            ..CpuMetrics::default()
        })
    }

    fn processes(&self, answers: &Answers, now: Instant) -> Vec<ServerProcess> {
        let commands: HashMap<u32, &str> = answers
            .command_lines
            .iter()
            .filter_map(|row| Some((row.process_id, row.command_line.as_deref()?.trim())))
            .collect();
        let memory_total = answers.memory.map_or(0, |memory| memory.total);
        let mut readings = HashMap::with_capacity(answers.processes.len());
        let mut remembered = self.remembered.lock();
        let processes = answers
            .processes
            .iter()
            .filter_map(|process| {
                // The pid 0 stands for the time no process used.
                let pid = i32::try_from(process.pid).ok().filter(|pid| *pid > 0)?;
                let reading = CpuReading {
                    started_ms: process.started_ms,
                    seconds: process.cpu_seconds,
                    at: now,
                };
                let cpu_percent = reading.percent_since(remembered.processes.get(&pid));
                readings.insert(pid, reading);
                let command = commands.get(&process.pid).copied().unwrap_or("");
                Some(ServerProcess {
                    pid,
                    name: process.name.clone(),
                    command: truncate_utf8_bytes(command, MAX_PROCESS_CMDLINE_BYTES).to_string(),
                    cpu_percent,
                    memory_bytes: process.memory_bytes,
                    memory_percent: percent_of(process.memory_bytes, memory_total) as f32,
                    // Windows has none: a process runs until it ends.
                    status: String::new(),
                    threads: i32::try_from(process.threads).unwrap_or(i32::MAX),
                    create_time_ms: process.started_ms,
                    username: answers
                        .users
                        .get(&process.user)
                        .cloned()
                        .unwrap_or_default(),
                })
            })
            .collect();
        remembered.processes = readings;
        processes
    }
}

/// How one processor spent the time between two readings, in percent.
struct ProcessorShare {
    busy: f64,
    interrupts: f64,
    deferred_calls: f64,
}

/// The shares of each processor in the order of their groups and numbers. A processor without an earlier reading has
/// none.
fn processor_shares(earlier: &[Processor], now: &[Processor]) -> Vec<ProcessorShare> {
    let mut shares: Vec<_> = now
        .iter()
        .filter_map(|now| {
            // Sums over several processors are named `_Total`.
            let (group, number) = now.name.split_once(',')?;
            let place: (u32, u32) = (group.parse().ok()?, number.parse().ok()?);
            let earlier = earlier.iter().find(|earlier| earlier.name == now.name)?;
            let elapsed = now
                .timestamp
                .checked_sub(earlier.timestamp)
                .filter(|elapsed| *elapsed > 0)?;
            let share = |time: fn(&Processor) -> u64| {
                percent_of(time(now).saturating_sub(time(earlier)), elapsed).min(100.0)
            };
            let share = ProcessorShare {
                busy: 100.0 - share(|one| one.percent_idle_time),
                interrupts: share(|one| one.percent_interrupt_time),
                deferred_calls: share(|one| one.percent_dpc_time),
            };
            Some((place, share))
        })
        .collect();
    shares.sort_by_key(|(place, _)| *place);
    shares.into_iter().map(|(_, share)| share).collect()
}

fn memory(answers: &Answers) -> Option<MemoryMetrics> {
    let Memory { total, available } = answers.memory?;
    let used = total.saturating_sub(available);
    let percent_used = percent_of(used, total);
    let page_files =
        |size: fn(&PageFile) -> u64| answers.page_files.iter().map(size).sum::<u64>() * 1024 * 1024;
    let swap_total = page_files(|file| file.allocated_base_size);
    let swap_used = page_files(|file| file.current_usage);
    Some(MemoryMetrics {
        total,
        free: available,
        used,
        percent_used,
        percent_free: 100.0 - percent_used,
        available,
        swap_total,
        swap_used,
        swap_free: swap_total.saturating_sub(swap_used),
        swap_percent_used: percent_of(swap_used, swap_total),
        ..MemoryMetrics::default()
    })
}

/// The volumes at letters, then those at folders. One without a size is a drive without a disc or a card.
fn disks(answers: &Answers) -> Option<Vec<BasicDiskMetrics>> {
    let mut disks: Vec<_> = answers
        .volumes
        .as_ref()?
        .iter()
        .filter(|volume| volume.total > 0 && !is_always_full_filesystem(&volume.file_system))
        .map(|volume| {
            let used = volume.total.saturating_sub(volume.free);
            let percent_used = percent_of(used, volume.total);
            let mut disk = BasicDiskMetrics {
                total: volume.total,
                free: volume.free,
                used,
                disk_path: volume.path.clone(),
                percent_used,
                percent_free: 100.0 - percent_used,
                device: volume.path.clone(),
                fstype: volume.file_system.clone(),
                ..BasicDiskMetrics::default()
            };
            let counters = answers
                .disk_counters
                .iter()
                .find(|counters| same_path(&counters.name, &volume.path));
            if let Some(counters) = counters {
                disk.read_bytes = counters.disk_read_bytes_persec;
                disk.write_bytes = counters.disk_write_bytes_persec;
                disk.read_count = counters.disk_reads_persec;
                disk.write_count = counters.disk_writes_persec;
            }
            disk
        })
        .collect();
    disks.sort_by_cached_key(|disk| {
        let is_folder = disk.disk_path.ends_with('\\');
        (is_folder, disk.disk_path.to_lowercase())
    });
    Some(disks)
}

fn same_path(one: &str, other: &str) -> bool {
    let plain = |path: &str| path.trim_end_matches('\\').to_lowercase();
    plain(one) == plain(other)
}

impl Answers {
    /// The folders volumes are mounted in.
    pub(super) fn folders(&self) -> Vec<String> {
        let folders = self.mount_points.iter().filter_map(MountPoint::folder);
        folders.collect()
    }
}

impl MountPoint {
    /// The path of the folder with a backslash at its end; none for the root of a drive.
    fn folder(&self) -> Option<String> {
        let (_, quoted) = self.directory.split_once("=\"")?;
        // In quotes, a backslash comes before every backslash and quote.
        let mut letters = quoted.strip_suffix('"')?.chars();
        let mut path = String::new();
        while let Some(letter) = letters.next() {
            path.push(match letter {
                '\\' => letters.next()?,
                _ => letter,
            });
        }
        let path = path.trim_end_matches('\\');
        (!path.ends_with(':')).then(|| format!("{path}\\"))
    }
}

fn network(answers: &Answers) -> Option<NetworkMetrics> {
    let is_shown = |name: &str| {
        answers
            .shown_adapters
            .iter()
            .any(|shown| shown.name == name)
    };
    let sum = |counts: &[Option<u64>]| counts.iter().flatten().sum();
    // The filters of an adapter are hidden adapters, which count its packets again.
    let adapters = answers.adapters.as_ref()?.iter();
    let interfaces = adapters
        .filter(|adapter| is_shown(&adapter.name))
        .map(|adapter| NetworkInterfaceMetrics {
            interface_name: adapter.name.clone(),
            bytes_received: sum(&[adapter.received_bytes]),
            bytes_sent: sum(&[adapter.sent_bytes]),
            packets_received: sum(&[
                adapter.received_unicast_packets,
                adapter.received_multicast_packets,
                adapter.received_broadcast_packets,
            ]),
            packets_sent: sum(&[
                adapter.sent_unicast_packets,
                adapter.sent_multicast_packets,
                adapter.sent_broadcast_packets,
            ]),
            errors_in: sum(&[adapter.received_packet_errors]),
            errors_out: sum(&[adapter.outbound_packet_errors]),
            drops_in: sum(&[adapter.received_discarded_packets]),
            drops_out: sum(&[adapter.outbound_discarded_packets]),
        });
    let count = |is_counted: fn(u8) -> bool| {
        let states = answers
            .connections
            .iter()
            .map(|connection| connection.state);
        states.filter(|state| is_counted(*state)).count() as i32
    };
    let connections = count(|state| state != Connection::BOUND);
    Some(NetworkMetrics {
        connections_total: connections + answers.udp_sockets.len() as i32,
        connections_established: count(|state| state == Connection::ESTABLISHED),
        connections_listen: count(|state| state == Connection::LISTENING),
        ..network_metrics(interfaces)
    })
}

fn host(answers: &Answers, clock: DateTime<Utc>) -> HostMetrics {
    let edition = answers.edition.clone().unwrap_or_default();
    let [major, minor, build, revision] = edition.version;
    let mut platform = edition.product_name;
    // The registry of Windows 11 still says 10.
    if build >= 22_000 {
        platform = platform.replacen("Windows 10", "Windows 11", 1);
    }
    if !platform.is_empty() && !platform.starts_with("Microsoft") {
        platform.insert_str(0, "Microsoft ");
    }
    let family = match edition.product_type.as_str() {
        "WinNT" => "Standalone Workstation",
        "LanmanNT" => "Server (Domain Controller)",
        "ServerNT" => "Server",
        _ => "",
    };
    let uptime = answers.uptime.as_secs();
    let clock = u64::try_from(clock.timestamp()).unwrap_or(0);
    HostMetrics {
        platform,
        platform_family: family.to_string(),
        platform_version: edition.release,
        kernel_version: if build == 0 {
            String::new()
        } else {
            format!("{major}.{minor}.{build}.{revision} Build {build}.{revision}")
        },
        kernel_arch: std::env::consts::ARCH.to_string(),
        os: "windows".to_string(),
        uptime_seconds: uptime,
        boot_time: clock.saturating_sub(uptime),
        host_id: parse_host_id(&answers.machine_id).unwrap_or_default(),
        virtualization_system: String::new(),
        virtualization_role: String::new(),
        num_processes: answers.processes.len() as u64,
    }
}

/// The Unix time in milliseconds of a moment as Windows counts it, in units of 100 ns since 1601; 0 for none.
pub(super) fn unix_ms(moment: u64) -> i64 {
    const FROM_1601_TO_1970_MS: u64 = 11_644_473_600_000;
    let unix_ms = (moment / 10_000).saturating_sub(FROM_1601_TO_1970_MS);
    i64::try_from(unix_ms).unwrap_or(0)
}

/// The load averages after `waiting` processes stood in the queue of the processors for `seconds` more.
pub(super) fn next_load(load: &LoadMetrics, waiting: f64, seconds: f64) -> LoadMetrics {
    let after = |average: f64, minutes: f64| {
        let kept = (-seconds / (minutes * 60.0)).exp();
        average * kept + waiting * (1.0 - kept)
    };
    LoadMetrics {
        load1: after(load.load1, 1.0),
        load5: after(load.load5, 5.0),
        load15: after(load.load15, 15.0),
    }
}
