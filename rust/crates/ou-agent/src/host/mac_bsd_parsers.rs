//! What the commands of macOS, FreeBSD and OpenBSD print, read for the report (`mac_bsd`).

use super::*;
use chrono::NaiveDateTime;

/// One of the systems whose report `mac_bsd` makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum System {
    MacOs,
    FreeBsd,
    OpenBsd,
}

/// The values `sysctl NAME...` prints: `name: value` a line, on OpenBSD `name=value`.
pub(super) fn system_values(text: &str) -> HashMap<&str, &str> {
    text.lines()
        .filter_map(|line| line.split_once([':', '=']))
        .map(|(name, value)| (name.trim(), value.trim()))
        .collect()
}

/// A mounted file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Mount {
    pub(super) device: String,
    pub(super) path: String,
    pub(super) fstype: String,
    options: Vec<String>,
}

impl Mount {
    /// Whether the report leaves it out: it holds no files, or it is an image and always full. A Mac mounts the
    /// images of installers and simulators with the file system of a disk, but nobody can write to them. Its
    /// system volume is read-only as well, and stands for the disk it is on.
    pub(super) fn is_left_out(&self, system: System) -> bool {
        let has = |option: &str| self.options.iter().any(|one| one == option);
        is_always_full_filesystem(&self.fstype)
            || (system == System::MacOs && self.path != "/" && has("local") && has("read-only"))
    }
}

/// The lines of `mount`: `DEVICE on PATH (TYPE, OPTION, ...)`, on OpenBSD `DEVICE on PATH type TYPE (OPTION, ...)`.
/// Of two file systems mounted at one path, only the later one can be reached.
pub(super) fn parse_mounts(text: &str, system: System) -> Vec<Mount> {
    let mut mounts: Vec<Mount> = Vec::new();
    for line in text.lines() {
        let Some((device, rest)) = line.split_once(" on /") else {
            continue;
        };
        let (place, options) = rest.rsplit_once(" (").unwrap_or((rest, ""));
        let mut options = options.trim_end().trim_end_matches(')').split(", ");
        let (path, fstype) = if system == System::OpenBsd {
            place.rsplit_once(" type ").unwrap_or((place, ""))
        } else {
            (place, options.next().unwrap_or(""))
        };
        let path = format!("/{path}");
        mounts.retain(|earlier| earlier.path != path);
        mounts.push(Mount {
            device: device.to_string(),
            path,
            fstype: fstype.to_string(),
            options: options.map(str::to_string).collect(),
        });
    }
    mounts
}

/// The numbers `ps` prints of a process.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct ProcessNumbers {
    pub(super) pid: i32,
    pub(super) memory_bytes: u64,
    pub(super) cpu_seconds: f64,
    pub(super) state: char,
    pub(super) threads: Option<i32>,
    /// When it started, in milliseconds since 1970; 0 of a process that FreeBSD has swapped out.
    pub(super) started_ms: i64,
    pub(super) user: String,
}

/// The lines of `ps -o pid= -o rss= -o time= -o state= [-o nlwp=] -o lstart= -o user=`. The pid 0 is the system
/// itself, which was never listed.
pub(super) fn parse_process_numbers(text: &str, with_threads: bool) -> Vec<ProcessNumbers> {
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse().ok().filter(|pid| *pid > 0)?;
            let memory_kib: u64 = fields.next()?.parse().ok()?;
            let cpu_seconds = parse_cpu_time(fields.next()?)?;
            let state = fields.next()?.chars().next()?;
            let threads = if with_threads {
                Some(fields.next()?.parse().ok()?)
            } else {
                None
            };
            let started_ms = match fields.next()? {
                "-" => 0,
                weekday => {
                    let date: Vec<&str> = std::iter::once(weekday)
                        .chain(fields.by_ref().take(4))
                        .collect();
                    NaiveDateTime::parse_from_str(&date.join(" "), "%a %b %d %H:%M:%S %Y")
                        .ok()?
                        .and_utc()
                        .timestamp_millis()
                }
            };
            Some(ProcessNumbers {
                pid,
                memory_bytes: memory_kib.saturating_mul(1024),
                cpu_seconds,
                state,
                threads,
                started_ms,
                user: fields.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// The seconds of `[[DD-]HH:]MM:SS.CC`.
fn parse_cpu_time(text: &str) -> Option<f64> {
    let (days, time) = text.split_once('-').unwrap_or(("0", text));
    let days: f64 = days.parse().ok()?;
    let seconds = time.split(':').try_fold(0.0, |sum, part| {
        part.parse::<f64>().ok().map(|part| sum * 60.0 + part)
    })?;
    Some(days * 86_400.0 + seconds)
}

/// The lines of `ps -o pid= -o COLUMN=`, a pid and a text that may have blanks.
pub(super) fn parse_texts_by_pid(text: &str) -> HashMap<i32, String> {
    text.lines()
        .filter_map(|line| {
            let (pid, text) = line.trim_start().split_once(' ')?;
            Some((pid.parse().ok()?, text.trim_end().to_string()))
        })
        .collect()
}

/// The command line in what `ps` prints as the arguments of a process: nothing for one of the system, which has only
/// its name in brackets, or for one that has ended. FreeBSD and OpenBSD put the name of the process table behind the
/// arguments when it is not that of the program.
pub(super) fn command_line(arguments: &str, name: &str) -> String {
    let without_name = |open: &str, close: char| {
        let text = arguments.strip_suffix(close)?;
        text.strip_suffix(name)?.strip_suffix(open)
    };
    if without_name("[", ']') == Some("")
        || without_name("(", ')') == Some("")
        || arguments == "<defunct>"
    {
        return String::new();
    }
    without_name(" (", ')').unwrap_or(arguments).to_string()
}

/// The arguments of each process, as `procstat --libxo=json -a arguments` prints them (FreeBSD).
pub(super) fn parse_procstat_arguments(text: &str) -> Option<HashMap<i32, Vec<String>>> {
    #[derive(Deserialize)]
    struct Answer {
        procstat: Processes,
    }
    #[derive(Deserialize)]
    struct Processes {
        arguments: HashMap<i32, Process>,
    }
    #[derive(Deserialize)]
    struct Process {
        #[serde(default)]
        arguments: Vec<String>,
    }
    // procstat writes a tab in an argument as it is, which JSON does not allow.
    let mut json = String::with_capacity(text.len());
    for letter in text.trim_end().chars() {
        if u32::from(letter) < 0x20 {
            json.push_str(&format!("\\u{:04x}", u32::from(letter)));
        } else {
            json.push(letter);
        }
    }
    let answer: Answer = serde_json::from_str(&json).ok()?;
    let processes = answer.procstat.arguments.into_iter();
    Some(
        processes
            .map(|(pid, process)| (pid, process.arguments))
            .collect(),
    )
}

/// The whole name of a process. The process table keeps `longest` bytes of it, and may cut a letter in two; the first
/// argument, or the script the process runs, has a longer one in full.
pub(super) fn whole_name(
    in_table: &str,
    longest: usize,
    first_argument: Option<&str>,
    command: &str,
) -> String {
    let kept = in_table.trim_end_matches(char::REPLACEMENT_CHARACTER);
    // A blank where the name was cut is not to be told from the end of the line.
    if kept.len() == in_table.len() && kept.len() + 1 < longest {
        return kept.to_string();
    }
    first_argument
        .into_iter()
        .chain(command.split(' '))
        .find_map(|argument| name_in_argument(argument, kept))
        .unwrap_or(kept)
        .to_string()
}

/// The words the report has for the state of a process.
pub(super) fn state_word(state: char, system: System) -> String {
    let word = match (state, system) {
        ('R', _) => "running",
        ('I', System::MacOs) => "idle",
        ('U' | 'D', System::MacOs) => "blocked",
        ('S' | 'I' | 'D', _) => "sleep",
        ('T', _) => "stop",
        ('W', _) => "wait",
        ('L', _) => "lock",
        ('Z', _) => "zombie",
        (other, _) => return other.to_string(),
    };
    word.to_string()
}

/// What `top -l 2` of a Mac measured between its two samples.
#[derive(Debug, Default, PartialEq)]
pub(super) struct TopSample {
    pub(super) user_percent: f64,
    pub(super) system_percent: f64,
    pub(super) idle_percent: f64,
    /// How many threads each process has.
    pub(super) threads: HashMap<i32, i32>,
}

/// The second sample of `top -l 2 -s 1 -stats pid,th`: the first says how busy the processors were in the moment `top`
/// started. A row is `PID TOTAL/RUNNING`, or only the total, each with a sign behind it when it changed.
pub(super) fn parse_top(text: &str) -> Option<TopSample> {
    let (first, sample) = text.rsplit_once("CPU usage:")?;
    if !first.contains("CPU usage:") {
        return None;
    }
    let mut lines = sample.lines();
    let mut result = TopSample::default();
    for part in lines.next()?.split(',') {
        let Some((number, what)) = part.trim().split_once("% ") else {
            continue;
        };
        // Apple prints 5.04 as `5.4`: whole ones and hundredths, each as a number.
        let (whole, hundredths) = number.split_once('.').unwrap_or((number, "0"));
        let percent = whole.parse::<f64>().ok()? + hundredths.parse::<f64>().ok()? / 100.0;
        match what {
            "user" => result.user_percent = percent,
            "sys" => result.system_percent = percent,
            "idle" => result.idle_percent = percent,
            _ => {}
        }
    }
    let rows = lines.skip_while(|line| !line.starts_with("PID"));
    result.threads = rows
        .filter_map(|row| {
            let mut fields = row.split_whitespace();
            Some((
                leading_number(fields.next()?)?,
                leading_number(fields.next()?)?,
            ))
        })
        .collect();
    Some(result)
}

fn leading_number<T: std::str::FromStr>(text: &str) -> Option<T> {
    let end = text
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(text.len());
    text[..end].parse().ok()
}

/// What a processor did since the system started, counted in clock ticks.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CpuTicks {
    user: u64,
    nice: u64,
    system: u64,
    interrupt: u64,
    idle: u64,
}

impl CpuTicks {
    fn total(self) -> u64 {
        self.user + self.nice + self.system + self.interrupt + self.idle
    }

    /// The ticks since `earlier`, unless a counter went back.
    fn since(self, earlier: Self) -> Option<Self> {
        Some(Self {
            user: self.user.checked_sub(earlier.user)?,
            nice: self.nice.checked_sub(earlier.nice)?,
            system: self.system.checked_sub(earlier.system)?,
            interrupt: self.interrupt.checked_sub(earlier.interrupt)?,
            idle: self.idle.checked_sub(earlier.idle)?,
        })
    }
}

/// `kern.cp_times` of FreeBSD, five counters for each processor, or `kern.cp_time` of OpenBSD, six for all of them
/// together: the fourth is the time spent waiting for a lock of the system.
pub(super) fn parse_cpu_ticks(text: &str, system: System) -> Vec<CpuTicks> {
    let counters: Vec<u64> = text
        .split([' ', ',', '\t'])
        .filter_map(|counter| counter.trim().parse().ok())
        .collect();
    let counters_each = if system == System::OpenBsd { 6 } else { 5 };
    counters
        .chunks_exact(counters_each)
        .filter_map(|counters| match counters {
            [user, nice, system, locks @ .., interrupt, idle] => Some(CpuTicks {
                user: *user,
                nice: *nice,
                system: system + locks.iter().sum::<u64>(),
                interrupt: *interrupt,
                idle: *idle,
            }),
            _ => None,
        })
        .collect()
}

/// How the processors spent the time between two readings of their counters.
pub(super) fn cpu_metrics(
    earlier: &[CpuTicks],
    now: &[CpuTicks],
    cores: usize,
) -> Option<CpuMetrics> {
    if earlier.len() != now.len() {
        return None;
    }
    let each: Vec<CpuTicks> = now
        .iter()
        .zip(earlier)
        .map(|(now, earlier)| now.since(*earlier))
        .collect::<Option<_>>()?;
    let sum = |counter: fn(&CpuTicks) -> u64| each.iter().map(counter).sum::<u64>() as f64;
    let total = sum(|ticks| ticks.total());
    if total == 0.0 {
        return None;
    }
    let percent = |counter| sum(counter) / total * 100.0;
    let busy = |ticks: &CpuTicks| match ticks.total() {
        0 => 0.0,
        total => (total - ticks.idle) as f64 / total as f64 * 100.0,
    };
    let busy_each: Vec<f64> = each.iter().map(busy).collect();
    Some(CpuMetrics {
        percent_used: busy_each.iter().sum::<f64>() / busy_each.len() as f64,
        cores,
        // OpenBSD has one set of counters for all processors, which says nothing of each.
        per_core_percent: if busy_each.len() == cores {
            busy_each
        } else {
            Vec::new()
        },
        time_user_percent: percent(|ticks| ticks.user),
        time_nice_percent: percent(|ticks| ticks.nice),
        time_system_percent: percent(|ticks| ticks.system),
        time_irq_percent: percent(|ticks| ticks.interrupt),
        time_idle_percent: percent(|ticks| ticks.idle),
        ..CpuMetrics::default()
    })
}

/// The memory of a machine that has `total` bytes, of which programs can still have `available`.
fn memory_metrics(total: u64, free: u64, available: u64) -> Option<MemoryMetrics> {
    if total == 0 {
        return None;
    }
    let available = available.min(total);
    let percent_used = (total - available) as f64 / total as f64 * 100.0;
    Some(MemoryMetrics {
        total,
        free,
        used: total - available,
        percent_used,
        percent_free: 100.0 - percent_used,
        available,
        ..MemoryMetrics::default()
    })
}

/// The number before (`vmstat -s`: `4096 bytes per page`) or behind (`vm_stat`: `Pages free: 1234.`) `label`.
fn counter(text: &str, label: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let (before, behind) = line.split_once(label)?;
        let number = if behind.is_empty() {
            before
        } else {
            behind.strip_prefix(':')?.trim_end_matches('.')
        };
        number.trim().parse().ok()
    })
}

/// The memory of a Mac, from `vm_stat`, which counts the speculative pages apart from the free ones.
pub(super) fn mac_memory(vm_stat: &str, total: u64) -> Option<MemoryMetrics> {
    let (_, page_size) = vm_stat.split_once("page size of ")?;
    let page_size: u64 = leading_number(page_size)?;
    let free = counter(vm_stat, "Pages free")? + counter(vm_stat, "Pages speculative")?;
    let available = free + counter(vm_stat, "Pages inactive")?;
    memory_metrics(total, free * page_size, available * page_size)
}

/// The memory of a FreeBSD server. Pages that wait to be written out can be had again too, and older releases count
/// some of the free ones as cached.
pub(super) fn freebsd_memory(values: &HashMap<&str, &str>) -> Option<MemoryMetrics> {
    let value = |name: &str| values.get(name).and_then(|value| value.parse::<u64>().ok());
    let page_size = value("vm.stats.vm.v_page_size")?;
    let free = value("vm.stats.vm.v_free_count")?;
    let cached = value("vm.stats.vm.v_cache_count").unwrap_or(0);
    let available = free
        + cached
        + value("vm.stats.vm.v_inactive_count")?
        + value("vm.stats.vm.v_laundry_count").unwrap_or(0);
    let memory = memory_metrics(
        value("hw.physmem")?,
        free * page_size,
        available * page_size,
    )?;
    Some(MemoryMetrics {
        buffers: value("vfs.bufspace").unwrap_or(0),
        cached: cached * page_size,
        ..memory
    })
}

/// The memory of an OpenBSD server, from `vmstat -s`, and what `top` says of its file cache, which programs can have.
pub(super) fn openbsd_memory(vmstat: &str, top: &str) -> Option<MemoryMetrics> {
    let page_size = counter(vmstat, "bytes per page")?;
    let pages = |label| counter(vmstat, label).map(|pages| pages * page_size);
    let free = pages("pages free")?;
    let (_, cache) = top.split_once("Cache: ")?;
    let cached = parse_size(cache.split_whitespace().next()?)?;
    let available = free + pages("pages inactive")? + cached;
    let memory = memory_metrics(pages("pages managed")?, free, available)?;
    Some(MemoryMetrics {
        buffers: cached,
        cached,
        ..memory
    })
}

/// The bytes of a size with its unit, such as `1024.75M`.
fn parse_size(text: &str) -> Option<u64> {
    let digits = text.trim_end_matches(|unit: char| unit.is_ascii_alphabetic());
    let unit: f64 = match text[digits.len()..].chars().next() {
        None | Some('B') => 1.0,
        Some('K') => 1024.0,
        Some('M') => 1024.0 * 1024.0,
        Some('G') => 1024.0 * 1024.0 * 1024.0,
        Some('T') => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        Some(_) => return None,
    };
    Some((digits.parse::<f64>().ok()? * unit) as u64)
}

/// The size of the swap space in bytes, and how much of it is used.
pub(super) type Swap = (u64, u64);

/// `vm.swapusage` of a Mac: `total = 2048.00M  used = 1024.75M  free = 1023.25M  (encrypted)`.
pub(super) fn mac_swap(text: &str) -> Option<Swap> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let size = |name: &str| {
        let at = words.iter().position(|word| *word == name)?;
        parse_size(words.get(at + 2)?)
    };
    Some((size("total")?, size("used")?))
}

/// `swapctl -lk` of FreeBSD, a line for each device behind the heading: `/dev/ada0p3 2097152 1024`.
pub(super) fn freebsd_swap(text: &str) -> Swap {
    let devices = text.lines().skip(1).filter_map(|line| {
        let mut numbers = line.split_whitespace().rev();
        let used: u64 = numbers.next()?.parse().ok()?;
        let size: u64 = numbers.next()?.parse().ok()?;
        Some((size * 1024, used * 1024))
    });
    devices.fold((0, 0), |sum, device| (sum.0 + device.0, sum.1 + device.1))
}

/// `swapctl -sk` of OpenBSD: `total: 2097152 1K-blocks allocated, 1024 used, 2096128 available`.
pub(super) fn openbsd_swap(text: &str) -> Option<Swap> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let size = |at: usize| words.get(at)?.parse::<u64>().ok().map(|kib| kib * 1024);
    Some((size(1)?, size(4)?))
}

/// The counters of a network interface, by the heading of their column.
pub(super) type Interface = (String, HashMap<String, u64>);

/// Adds the counters that `netstat -i` prints of each interface. The rows of its addresses are left out: they count
/// the same bytes again. An interface without an address of its own has that column empty, so the counters are taken
/// from the right.
pub(super) fn add_interfaces(text: &str, interfaces: &mut Vec<Interface>) {
    let mut lines = text
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>());
    let headings = lines.next().unwrap_or_default();
    let Some(headings) = headings.get(4..) else {
        return;
    };
    for fields in lines {
        if !fields
            .get(2)
            .is_some_and(|network| network.starts_with("<Link"))
        {
            continue;
        }
        let Some(first) = fields
            .len()
            .checked_sub(headings.len())
            .filter(|first| *first >= 3)
        else {
            continue;
        };
        let name = fields[0].trim_end_matches('*');
        let at = match interfaces.iter().position(|(known, _)| known == name) {
            Some(at) => at,
            None => {
                interfaces.push((name.to_string(), HashMap::new()));
                interfaces.len() - 1
            }
        };
        for (heading, value) in headings.iter().zip(&fields[first..]) {
            if let Ok(value) = value.parse() {
                interfaces[at]
                    .1
                    .entry((*heading).to_string())
                    .or_insert(value);
            }
        }
    }
}

/// The network part of the report: the interfaces of the machine itself that carried something.
pub(super) fn network_metrics(interfaces: &[Interface]) -> NetworkMetrics {
    let mut metrics = NetworkMetrics::default();
    for (name, counters) in interfaces {
        let counter = |heading: &str| counters.get(heading).copied().unwrap_or(0);
        let interface = NetworkInterfaceMetrics {
            interface_name: name.clone(),
            bytes_received: counter("Ibytes"),
            bytes_sent: counter("Obytes"),
            packets_received: counter("Ipkts"),
            packets_sent: counter("Opkts"),
            errors_in: counter("Ierrs"),
            errors_out: counter("Oerrs"),
            drops_in: counter("Idrop"),
            // OpenBSD's heading is the second.
            drops_out: counter("Drop").max(counter("Odrop")),
        };
        let carried = [
            (&mut metrics.total_bytes_received, interface.bytes_received),
            (&mut metrics.total_bytes_sent, interface.bytes_sent),
            (
                &mut metrics.total_packets_received,
                interface.packets_received,
            ),
            (&mut metrics.total_packets_sent, interface.packets_sent),
        ];
        if is_virtual_interface(name) || carried.iter().all(|(_, count)| *count == 0) {
            continue;
        }
        for (total, count) in carried {
            *total = total.saturating_add(count);
        }
        metrics.interfaces.push(interface);
    }
    metrics
}

/// How many sockets `netstat -an` lists: all, those with a connection, and those that wait for one. A connection that
/// has ended (`TIME_WAIT`) belongs to no program any more, and was never counted.
pub(super) fn count_sockets(text: &str) -> (i32, i32, i32) {
    let (mut all, mut established, mut listening) = (0, 0, 0);
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let protocol = fields.next().unwrap_or("");
        let state = fields.next_back().unwrap_or("");
        if !(protocol.starts_with("tcp") || protocol.starts_with("udp")) || state == "TIME_WAIT" {
            continue;
        }
        all += 1;
        established += i32::from(state == "ESTABLISHED");
        listening += i32::from(state == "LISTEN");
    }
    (all, established, listening)
}

/// The three averages of `vm.loadavg`, with or without its brackets.
pub(super) fn parse_loadavg(text: &str) -> Option<LoadMetrics> {
    parse_proc_loadavg(text.trim_matches(|c| c == '{' || c == '}'))
}

/// When the system started, in seconds since 1970: `{ sec = 1700000000, usec = 123456 } Tue Nov 14 ...`, on OpenBSD
/// (`sysctl -n`) the number alone.
pub(super) fn parse_boot_time(text: &str) -> Option<u64> {
    let number = text.split_once("sec = ").map_or(text, |(_, number)| number);
    leading_number(number)
}

/// The id Apple gave the machine, in what `ioreg -rd1 -c IOPlatformExpertDevice` prints.
pub(super) fn parse_platform_uuid(text: &str) -> Option<String> {
    let line = text
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))?;
    let (_, id) = line.split_once('=')?;
    parse_host_id(id.trim().trim_matches('"'))
}

/// The id of a machine, in small letters as the report always had it, unless it is empty or all zeros.
pub(super) fn parse_host_id(text: &str) -> Option<String> {
    parse_host_id_text(text).map(|id| id.to_lowercase())
}
