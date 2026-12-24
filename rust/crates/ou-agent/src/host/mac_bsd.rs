//! The report of a Mac, a FreeBSD or an OpenBSD server. These systems have no `/proc`: `statfs` tells the usage of a
//! disk, and the system's own commands tell everything else (`mac_bsd_parsers` reads what they print).

use super::mac_bsd_parsers::{
    add_interfaces, command_line, count_sockets, cpu_metrics, freebsd_memory, freebsd_swap,
    mac_memory, mac_swap, network_metrics, openbsd_memory, openbsd_swap, parse_boot_time,
    parse_cpu_ticks, parse_host_id, parse_loadavg, parse_mounts, parse_platform_uuid,
    parse_process_numbers, parse_procstat_arguments, parse_texts_by_pid, parse_top, state_word,
    system_values, whole_name, CpuTicks, Mount, System, TopSample,
};
use super::*;
use std::sync::{mpsc, Arc};

/// Runs a command of the system: the program, its arguments, and how long it may take.
type Run = Box<dyn Fn(&str, &[&str], Duration) -> CommandOutput + Send + Sync>;

/// Size, free and used bytes of a disk, and its used and free share in percent.
type DiskUsage = (u64, u64, u64, f64, f64);

/// Asks for the usage of the disk a path is on.
type AskUsage = fn(&str) -> Result<DiskUsage, String>;

/// How long the disks may take to answer. Only a share whose server is gone takes longer.
const DISK_LIMIT: Duration = Duration::from_secs(5);

/// How often the log repeats a problem that lasts.
const PROBLEM_REPEAT_INTERVAL: Duration = Duration::from_secs(10 * 60);

/// How long the facts of a Mac are kept before they are read again: they change with an update only.
const FACTS_MAX_AGE: Duration = Duration::from_secs(60 * 60);

/// All file systems but those of other machines, for `mount -t`.
const LOCAL_FILE_SYSTEMS: &str = "nonfs,smbfs,afpfs,webdav,ftp";

/// The machine the agent runs on.
#[cfg(any(target_os = "macos", target_os = "freebsd", target_os = "openbsd"))]
pub(super) static THIS_HOST: LazyLock<MacBsdHost> = LazyLock::new(|| {
    let system = if cfg!(target_os = "macos") {
        System::MacOs
    } else if cfg!(target_os = "freebsd") {
        System::FreeBsd
    } else {
        System::OpenBsd
    };
    let run = move |program: &str, arguments: &[&str], limit: Duration| {
        run_plainly(system, program, arguments, limit)
    };
    MacBsdHost::new(system, Box::new(run), disk_usage_of)
});

/// Runs a command so that it prints in English, dates in UTC, and letters that are not ASCII as they are.
pub(super) fn run_plainly(
    system: System,
    program: &str,
    arguments: &[&str],
    limit: Duration,
) -> CommandOutput {
    let mut command = Command::new(program);
    command.args(arguments).env("TZ", "UTC");
    if system == System::FreeBsd {
        // With a UTF-8 locale, FreeBSD's `ps` prints a question mark for each such letter.
        command.env("LC_ALL", "C");
    } else {
        command.env_remove("LC_ALL").envs([
            ("LC_CTYPE", "en_US.UTF-8"),
            ("LC_MESSAGES", "C"),
            ("LC_NUMERIC", "C"),
            ("LC_TIME", "C"),
        ]);
    }
    run_command(command, limit)
}

/// What `statfs` says of the disk `path` is on. The blocks left for programs are less than none on a disk that is
/// filled into what the system keeps back.
pub(super) fn disk_usage_of(path: &str) -> Result<DiskUsage, String> {
    let disk = rustix::fs::statfs(path).map_err(|err| err.to_string())?;
    let available = (disk.f_bavail as i64).max(0) as u64;
    Ok(disk_usage(
        disk.f_bsize as u64,
        disk.f_blocks,
        disk.f_bfree,
        available,
    ))
}

/// The processor time a process had used when it was read. A later process can have the same pid, but not the same
/// start.
#[derive(Debug, Clone, Copy)]
struct CpuReading {
    started_ms: i64,
    seconds: f64,
    at: Instant,
}

impl CpuReading {
    /// What the process used since an earlier reading, in percent of one processor, as `top` counts it. The first
    /// reading of a process has none.
    fn percent_since(&self, earlier: Option<&Self>) -> f64 {
        let Some(earlier) = earlier.filter(|earlier| earlier.started_ms == self.started_ms) else {
            return 0.0;
        };
        let elapsed = self.at.saturating_duration_since(earlier.at).as_secs_f64();
        let used = self.seconds - earlier.seconds;
        if elapsed > 0.0 && used > 0.0 {
            used / elapsed * 100.0
        } else {
            0.0
        }
    }
}

/// What a report leaves for the next one.
#[derive(Default)]
struct Remembered {
    cpu_ticks: Vec<CpuTicks>,
    processes: HashMap<i32, CpuReading>,
    mac_facts: Option<(Instant, MacFacts)>,
}

#[derive(Debug, Clone, Default)]
struct MacFacts {
    version: String,
    host_id: String,
}

/// A machine whose report is made from its commands and `statfs`.
pub(super) struct MacBsdHost {
    system: System,
    run: Run,
    ask_usage: AskUsage,
    /// How long the disks may take to answer.
    pub(super) disk_limit: Duration,
    remembered: Mutex<Remembered>,
    /// The paths whose disk was asked and has not answered yet.
    unanswered: Arc<Mutex<HashSet<String>>>,
    /// What does not work, and when the log said so.
    problems: Mutex<HashMap<String, (String, Instant)>>,
}

impl MacBsdHost {
    pub(super) fn new(system: System, run: Run, ask_usage: AskUsage) -> Self {
        Self {
            system,
            run,
            ask_usage,
            disk_limit: DISK_LIMIT,
            remembered: Mutex::default(),
            unanswered: Arc::default(),
            problems: Mutex::default(),
        }
    }

    /// Makes the report. `now` is the moment the processes are read at, `clock` the time of day.
    pub(super) fn report(
        &self,
        secret_key: &str,
        agent_version: &str,
        watched: Option<&WatchedProcesses>,
        now: Instant,
        clock: DateTime<Utc>,
    ) -> ServerMonitorReport {
        let text = self.ask("sysctl", self.value_names());
        let values = system_values(&text);
        let top = (self.system == System::MacOs)
            .then(|| {
                // Without `-F` and `-R` it would also go through the memory of every process, which takes long.
                let arguments = ["-l", "2", "-s", "1", "-F", "-R", "-stats", "pid,th"];
                parse_top(&self.ask("top", &arguments))
            })
            .flatten();
        let cpu_metrics = self.cpu(&values, top.as_ref());
        let memory_metrics = self.memory(&values);
        let memory_total = memory_metrics.as_ref().map_or(0, |memory| memory.total);
        let threads = top.map(|top| top.threads).unwrap_or_default();
        let (mut processes, listed) = self.processes(memory_total, &threads, now);
        processes.sort_by(|a, b| {
            b.cpu_percent
                .total_cmp(&a.cpu_percent)
                .then_with(|| b.memory_bytes.cmp(&a.memory_bytes))
                .then_with(|| a.pid.cmp(&b.pid))
        });
        // A server always runs some: none means that they could not be read, not that all have stopped.
        let processes = (!processes.is_empty())
            .then(|| select_top_and_watched_processes(processes, watched, MAX_REPORTED_PROCESSES));
        let metrics = BasicInfrastructureMetrics {
            cpu_metrics,
            memory_metrics,
            disk_metrics: self.disks(),
            network_metrics: self.network(),
            load_metrics: values
                .get("vm.loadavg")
                .and_then(|text| parse_loadavg(text)),
            host_metrics: Some(self.host(&values, listed, now, clock)),
        };
        for (part, missing) in [
            ("the usage of the processors", metrics.cpu_metrics.is_none()),
            ("the memory", metrics.memory_metrics.is_none()),
            ("the disks", metrics.disk_metrics.is_none()),
            ("the network", metrics.network_metrics.is_none()),
            ("the load", metrics.load_metrics.is_none()),
            ("the processes", processes.is_none()),
        ] {
            self.note(
                part,
                missing.then(|| "the report is sent without it".to_string()),
            );
        }
        ServerMonitorReport {
            secret_key: secret_key.to_string(),
            basic_infrastructure_metrics: metrics,
            request_received_at: clock.to_rfc3339_opts(SecondsFormat::Millis, true),
            only_check_request_received_at: false,
            watched_processes: processes.as_ref().and(watched).cloned(),
            processes,
            hostname: values
                .get("kern.hostname")
                .filter(|name| !name.is_empty())
                .map_or("unknown", |name| *name)
                .to_string(),
            agent_version: agent_version.to_string(),
        }
    }

    /// What a command prints. The log says when it fails without printing anything.
    fn ask(&self, program: &str, arguments: &[&str]) -> String {
        let output = (self.run)(program, arguments, HOST_METRICS_CMD_TIMEOUT);
        let failure = output.failure.filter(|_| output.stdout.is_empty());
        self.note([&[program], arguments].concat().join(" ").as_str(), failure);
        output.stdout
    }

    /// Writes a problem into the log when it is new or another one, again while it lasts, and once more when it is
    /// over. Returns whether it wrote.
    pub(super) fn note(&self, what: &str, problem: Option<String>) -> bool {
        let mut problems = self.problems.lock();
        let Some(problem) = problem else {
            let over = problems.remove(what).is_some();
            if over {
                info!(what, "The agent can read this again");
            }
            return over;
        };
        let said = problems
            .get(what)
            .is_some_and(|(last, at)| *last == problem && at.elapsed() < PROBLEM_REPEAT_INTERVAL);
        if !said {
            warn!(what, reason = %problem, "The agent could not read this from the system");
            problems.insert(what.to_string(), (problem, Instant::now()));
        }
        !said
    }

    /// The values the report takes from `sysctl`.
    fn value_names(&self) -> &'static [&'static str] {
        match self.system {
            System::MacOs => &[
                "hw.machine",
                "hw.memsize",
                "hw.ncpu",
                "kern.boottime",
                "kern.hostname",
                "kern.osrelease",
                "vm.loadavg",
                "vm.swapusage",
            ],
            System::FreeBsd => &[
                "hw.machine",
                "hw.ncpu",
                "hw.physmem",
                "kern.boottime",
                "kern.cp_times",
                "kern.hostname",
                "kern.hostuuid",
                "kern.osrelease",
                "vfs.bufspace",
                "vm.loadavg",
                "vm.stats.vm.v_cache_count",
                "vm.stats.vm.v_free_count",
                "vm.stats.vm.v_inactive_count",
                "vm.stats.vm.v_laundry_count",
                "vm.stats.vm.v_page_size",
            ],
            System::OpenBsd => &[
                "hw.machine",
                "hw.ncpuonline",
                "hw.uuid",
                "kern.cp_time",
                "kern.hostname",
                "kern.osrelease",
                "vm.loadavg",
            ],
        }
    }

    /// Reads the counters of the processors, so that the first report has earlier ones to compare with. `top` of a Mac
    /// compares by itself.
    pub(super) fn read_cpu_ticks(&self) {
        if self.system != System::MacOs {
            let text = self.ask("sysctl", self.value_names());
            self.cpu(&system_values(&text), None);
        }
    }

    fn cpu(&self, values: &HashMap<&str, &str>, top: Option<&TopSample>) -> Option<CpuMetrics> {
        let (cores, ticks) = match self.system {
            System::OpenBsd => ("hw.ncpuonline", "kern.cp_time"),
            _ => ("hw.ncpu", "kern.cp_times"),
        };
        let cores = values.get(cores)?.parse().ok()?;
        if self.system == System::MacOs {
            return top.map(|top| CpuMetrics {
                percent_used: top.user_percent + top.system_percent,
                cores,
                time_user_percent: top.user_percent,
                time_system_percent: top.system_percent,
                time_idle_percent: top.idle_percent,
                ..CpuMetrics::default()
            });
        }
        let ticks = parse_cpu_ticks(values.get(ticks)?, self.system);
        let earlier = std::mem::replace(&mut self.remembered.lock().cpu_ticks, ticks.clone());
        cpu_metrics(&earlier, &ticks, cores)
    }

    fn memory(&self, values: &HashMap<&str, &str>) -> Option<MemoryMetrics> {
        let (memory, swap) = match self.system {
            System::MacOs => {
                let total = values.get("hw.memsize")?.parse().ok()?;
                let swap = values.get("vm.swapusage").and_then(|text| mac_swap(text));
                (mac_memory(&self.ask("vm_stat", &[]), total), swap)
            }
            System::FreeBsd => {
                let swap = freebsd_swap(&self.ask("swapctl", &["-lk"]));
                (freebsd_memory(values), Some(swap))
            }
            System::OpenBsd => {
                // It fails on a machine without swap space, which is no problem.
                let swap = (self.run)("swapctl", &["-sk"], HOST_METRICS_CMD_TIMEOUT).stdout;
                let vmstat = self.ask("vmstat", &["-s"]);
                let top = self.ask("top", &["-b", "-d1"]);
                (openbsd_memory(&vmstat, &top), openbsd_swap(&swap))
            }
        };
        let (swap_total, swap_used) = swap.unwrap_or_default();
        memory.map(|memory| MemoryMetrics {
            swap_total,
            swap_used,
            swap_free: swap_total.saturating_sub(swap_used),
            swap_percent_used: if swap_total == 0 {
                0.0
            } else {
                swap_used as f64 / swap_total as f64 * 100.0
            },
            ..memory
        })
    }

    /// The usage of every mounted disk, those of other machines too; none when they could not be listed at all.
    fn disks(&self) -> Option<Vec<BasicDiskMetrics>> {
        let mounts = self.mounts()?;
        let mut usages = self.usages(&mounts);
        let mut disks = Vec::with_capacity(mounts.len());
        let mut failures = Vec::new();
        for mount in mounts {
            let failure = match usages.remove(&mount.path) {
                Some(Ok((total, free, used, percent_used, percent_free))) => {
                    disks.push(BasicDiskMetrics {
                        total,
                        free,
                        used,
                        disk_path: mount.path,
                        percent_used,
                        percent_free,
                        device: mount.device,
                        fstype: mount.fstype,
                        ..BasicDiskMetrics::default()
                    });
                    continue;
                }
                Some(Err(reason)) => reason,
                None => "no answer; is its server gone?".to_string(),
            };
            failures.push(format!("{}: {failure}", mount.path));
        }
        self.note(
            "the usage of a disk",
            (!failures.is_empty()).then(|| failures.join("; ")),
        );
        Some(disks)
    }

    /// The mounted file systems that belong into the report. On a Mac `mount` asks each of them whether it is sealed,
    /// so a share whose server is gone holds it up; then those of the machine itself are listed.
    fn mounts(&self) -> Option<Vec<Mount>> {
        let mut output = (self.run)("mount", &[], self.disk_limit);
        self.note("the shares of other machines", output.failure.clone());
        if output.failure.is_some() {
            output = (self.run)("mount", &["-t", LOCAL_FILE_SYSTEMS], self.disk_limit);
        }
        let mut mounts = parse_mounts(&output.stdout, self.system);
        mounts.retain(|mount| !mount.is_left_out(self.system));
        output.failure.is_none().then_some(mounts)
    }

    /// Asks all disks at once, each in a thread of its own: the system may hold whoever asks for a share whose server
    /// is gone. Such a share is asked again only when it has answered.
    fn usages(&self, mounts: &[Mount]) -> HashMap<String, Result<DiskUsage, String>> {
        let (answers, answered) = mpsc::channel();
        for mount in mounts {
            let path = mount.path.clone();
            if !self.unanswered.lock().insert(path.clone()) {
                continue;
            }
            let (ask_usage, answers) = (self.ask_usage, answers.clone());
            let unanswered = Arc::clone(&self.unanswered);
            std::thread::spawn(move || {
                let usage = ask_usage(&path);
                unanswered.lock().remove(&path);
                let _ = answers.send((path, usage));
            });
        }
        drop(answers);
        let deadline = Instant::now() + self.disk_limit;
        let mut usages = HashMap::new();
        while let Ok((path, usage)) =
            answered.recv_timeout(deadline.saturating_duration_since(Instant::now()))
        {
            usages.insert(path, usage);
        }
        usages
    }

    fn network(&self) -> Option<NetworkMetrics> {
        let ways: &[&str] = match self.system {
            System::OpenBsd => &["-inb", "-ind", "-ine"],
            _ => &["-ibdnW"],
        };
        let mut interfaces = Vec::new();
        for way in ways {
            add_interfaces(&self.ask("netstat", &[way]), &mut interfaces);
        }
        if interfaces.is_empty() {
            return None;
        }
        let (all, established, listening) = count_sockets(&self.ask("netstat", &["-an"]));
        Some(NetworkMetrics {
            connections_total: all,
            connections_established: established,
            connections_listen: listening,
            ..network_metrics(&interfaces)
        })
    }

    /// The running processes, and how many the system listed. Names, arguments and dates can have blanks, so each is
    /// the last column of a call of its own. `ucomm` is the name in the process table: a process can change its
    /// arguments, as nginx does, but not that name.
    fn processes(
        &self,
        memory_total: u64,
        threads: &HashMap<i32, i32>,
        now: Instant,
    ) -> (Vec<ServerProcess>, u64) {
        let ps = |columns: &[&str]| {
            let mut arguments = vec!["-axww"];
            arguments.extend(columns.iter().flat_map(|column| ["-o", *column]));
            self.ask("ps", &arguments)
        };
        let (columns, longest_name): (&[&str], usize) = match self.system {
            System::MacOs => (&["pid=", "rss=", "time=", "state=", "lstart=", "user="], 16),
            System::FreeBsd => (
                &[
                    "pid=", "rss=", "time=", "state=", "nlwp=", "lstart=", "ruser=",
                ],
                19,
            ),
            System::OpenBsd => (
                &["pid=", "rss=", "time=", "state=", "lstart=", "ruser="],
                23,
            ),
        };
        let numbers = parse_process_numbers(&ps(columns), self.system == System::FreeBsd);
        let names = parse_texts_by_pid(&ps(&["pid=", "ucomm="]));
        let exact = (self.system == System::FreeBsd)
            .then(|| self.ask("procstat", &["--libxo=json", "-a", "arguments"]))
            .and_then(|text| parse_procstat_arguments(&text));
        let (first_arguments, commands) = match exact {
            Some(arguments) => arguments
                .into_iter()
                .filter_map(|(pid, arguments)| {
                    let first = arguments.first()?.clone();
                    Some(((pid, first), (pid, arguments.join(" "))))
                })
                .unzip(),
            None => {
                let mut commands = parse_texts_by_pid(&ps(&["pid=", "args="]));
                for (pid, command) in &mut commands {
                    let name = names.get(pid).map_or("", String::as_str);
                    *command = command_line(command, name);
                }
                // On a Mac, `comm` is the first argument in full.
                let first_arguments = match self.system {
                    System::MacOs => parse_texts_by_pid(&ps(&["pid=", "comm="])),
                    _ => HashMap::new(),
                };
                (first_arguments, commands)
            }
        };
        let listed = numbers.len() as u64;
        let mut readings = HashMap::with_capacity(numbers.len());
        let mut remembered = self.remembered.lock();
        let processes = numbers
            .into_iter()
            .filter_map(|process| {
                let earlier = remembered.processes.get(&process.pid);
                // FreeBSD tells neither the start nor the time of a process it has swapped out. It is the one known
                // before, and has not run since.
                let (started_ms, seconds) = match earlier.filter(|_| process.started_ms == 0) {
                    Some(known) => (known.started_ms, known.seconds),
                    None => (process.started_ms, process.cpu_seconds),
                };
                let reading = CpuReading {
                    started_ms,
                    seconds,
                    at: now,
                };
                let cpu_percent = reading.percent_since(earlier);
                readings.insert(process.pid, reading);
                // It has ended between the calls when it has no name.
                let name = names.get(&process.pid)?;
                let command = commands.get(&process.pid).map_or("", String::as_str);
                let first_argument = first_arguments.get(&process.pid).map(String::as_str);
                Some(ServerProcess {
                    pid: process.pid,
                    name: whole_name(name, longest_name, first_argument, command),
                    command: truncate_utf8_bytes(command, MAX_PROCESS_CMDLINE_BYTES).to_string(),
                    cpu_percent,
                    memory_bytes: process.memory_bytes,
                    memory_percent: if memory_total == 0 {
                        0.0
                    } else {
                        100.0 * process.memory_bytes as f32 / memory_total as f32
                    },
                    status: state_word(process.state, self.system),
                    threads: process
                        .threads
                        .or_else(|| threads.get(&process.pid).copied())
                        .unwrap_or(0),
                    create_time_ms: started_ms,
                    username: process.user,
                })
            })
            .collect();
        remembered.processes = readings;
        (processes, listed)
    }

    fn host(
        &self,
        values: &HashMap<&str, &str>,
        num_processes: u64,
        now: Instant,
        clock: DateTime<Utc>,
    ) -> HostMetrics {
        let value = |name: &str| values.get(name).map_or("", |value| *value);
        let release = value("kern.osrelease").to_lowercase();
        let host_id = |name: &str| parse_host_id(value(name)).unwrap_or_default();
        let (platform, family, version, host_id) = match self.system {
            System::MacOs => {
                let facts = self.mac_facts(now);
                let server = Path::new("/System/Library/CoreServices/ServerVersion.plist").exists();
                let family = if server {
                    "Server"
                } else {
                    "Standalone Workstation"
                };
                ("darwin", family, facts.version, facts.host_id)
            }
            System::FreeBsd => ("freebsd", "", release.clone(), host_id("kern.hostuuid")),
            System::OpenBsd => ("openbsd", "", release.clone(), host_id("hw.uuid")),
        };
        // OpenBSD prints a date unless it is asked for the value alone.
        let boot_time = match self.system {
            System::OpenBsd => parse_boot_time(&self.ask("sysctl", &["-n", "kern.boottime"])),
            _ => parse_boot_time(value("kern.boottime")),
        };
        let clock = u64::try_from(clock.timestamp()).unwrap_or(0);
        HostMetrics {
            platform: platform.to_string(),
            platform_family: family.to_string(),
            platform_version: version,
            kernel_version: release,
            kernel_arch: value("hw.machine").to_string(),
            os: platform.to_string(),
            uptime_seconds: boot_time.map_or(0, |boot_time| clock.saturating_sub(boot_time)),
            boot_time: boot_time.unwrap_or(0),
            host_id,
            virtualization_system: String::new(),
            virtualization_role: String::new(),
            num_processes,
        }
    }

    /// The version of macOS and the id of the machine, read again only once an hour. When they cannot be read, the
    /// last ones stand.
    fn mac_facts(&self, now: Instant) -> MacFacts {
        let known = self.remembered.lock().mac_facts.clone();
        if let Some((at, facts)) = &known {
            if now.saturating_duration_since(*at) < FACTS_MAX_AGE {
                return facts.clone();
            }
        }
        let version = self.ask("sw_vers", &["-productVersion"]).trim().to_string();
        let ioreg = self.ask("ioreg", &["-rd1", "-c", "IOPlatformExpertDevice"]);
        let host_id = parse_platform_uuid(&ioreg).unwrap_or_default();
        let facts = MacFacts { version, host_id };
        if facts.version.is_empty() || facts.host_id.is_empty() {
            return known.map_or(facts, |(_, facts)| facts);
        }
        self.remembered.lock().mac_facts = Some((now, facts.clone()));
        facts
    }
}
