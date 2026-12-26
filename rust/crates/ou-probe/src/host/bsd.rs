//! What a probe reads of a FreeBSD or an OpenBSD server over SSH: the read-only commands of these
//! systems, which have no `/proc`, and what their answers say.

use super::otlp::{
    HostDiskSnapshot, HostFilesystemSnapshot, HostLoadAverageSnapshot, HostMemorySnapshot,
    HostNetworkInterfaceSnapshot, HostSwapSnapshot,
};
use super::ssh::{RawCpuCounters, Section, SystemReadings};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;

/// What a FreeBSD server is asked.
pub(super) const FREEBSD_SECTIONS: &[Section] = &[
    (
        "SYSCTL",
        "sysctl hw.ncpu hw.physmem kern.cp_time kern.boottime vm.loadavg vfs.bufspace \
         vm.stats.vm.v_page_size vm.stats.vm.v_free_count vm.stats.vm.v_inactive_count \
         vm.stats.vm.v_cache_count kstat.zfs.misc.arcstats.size security.bsd.see_other_uids",
    ),
    ("CLOCK", "date +%s"),
    ("USER_ID", "id -u"),
    ("SWAP", "swapinfo -k"),
    ("DF", "df -kTi"),
    ("NETSTAT", "netstat -ibnW"),
    ("IOSTAT", "iostat -Ix"),
    ("IFCONFIG", "ifconfig -a"),
    ("PROC_STATES", "ps -axo stat="),
];

/// What an OpenBSD server is asked. Of its programs only `systat` tells what a disk read from what
/// it wrote, and how much the file cache holds. The one page it prints here counts from the start
/// of the server, divided by the seconds to the next, which are one (`-s 1`).
pub(super) const OPENBSD_SECTIONS: &[Section] = &[
    (
        "SYSCTL",
        "sysctl hw.ncpuonline hw.physmem kern.cp_time vm.loadavg",
    ),
    ("BOOT_TIME", "sysctl -n kern.boottime"),
    ("CLOCK", "date +%s"),
    ("VMSTAT", "vmstat -s"),
    ("SYSTAT", "systat -a -b -s 1 -w 120 iostat"),
    ("SWAP", "swapctl -lk"),
    ("DF", "df -ki"),
    ("MOUNT", "mount"),
    ("NETSTAT", "netstat -ibn"),
    ("IFCONFIG", "ifconfig -a"),
    ("PROC_STATES", "ps -axo stat="),
];

/// The processes of either, the busiest first, with an option for each column: FreeBSD takes the
/// rest of an option for the title of the first.
pub(super) const TOP_PROCESSES: &str =
    "ps -axwwr -o pid= -o user= -o pcpu= -o rss= -o comm= -o args=";

/// The process under which FreeBSD lists the time that none used.
pub(super) const IDLE_PROCESS: &str = "[idle]";

/// Interfaces that carry what another one does, or nothing that leaves the server.
const INTERFACES_LEFT_OUT: &[&str] = &["enc", "epair", "lo", "pflog", "pfsync"];

/// What is listed as a disk and is none, or is a second way to one that has its own name.
const DISKS_LEFT_OUT: &[&str] = &["cd", "fd", "md", "pass", "rd", "ses", "vnd"];

const KIB: f64 = 1024.0;

/// The units `systat` writes behind a number, each 1024 of the one before.
const UNITS: [&str; 7] = ["", "K", "M", "G", "T", "P", "E"];

/// What the answers of a server say of it.
pub(super) fn readings(sections: &BTreeMap<String, String>, start_time_ms: i64) -> SystemReadings {
    let answer = |name: &str| sections.get(name).map_or("", String::as_str);
    let system = Values::of(answer("SYSCTL"));
    let systat = answer("SYSTAT");

    let started_at = system
        .number("kern.boottime")
        .or_else(|| first_number(answer("BOOT_TIME")));
    // By the server's own clock, which may be another than the probe's.
    let uptime_seconds = first_number(answer("CLOCK"))
        .zip(started_at)
        .map(|(now, started_at)| now - started_at)
        .filter(|seconds| *seconds >= 0.0);

    let mut disks = disks_of(answer("IOSTAT"), ("kr/i", "kw/i"), KIB, start_time_ms);
    disks.extend(disks_of(systat, ("READ", "WRITE"), 1.0, start_time_ms));

    SystemReadings {
        ip_addresses: addresses(answer("IFCONFIG")),
        cpu_cores: system
            .number("hw.ncpuonline")
            .or_else(|| system.number("hw.ncpu")),
        raw_cpu_counters: cpu_counters(&system.numbers("kern.cp_time")),
        memory: freebsd_memory(&system)
            .or_else(|| openbsd_memory(&system, answer("VMSTAT"), systat)),
        swap: swap(answer("SWAP")),
        load_average: load_average(&system.numbers("vm.loadavg")),
        uptime_seconds,
        filesystems: filesystems(answer("DF"), answer("MOUNT")),
        network_interfaces: network_interfaces(answer("NETSTAT"), start_time_ms),
        disks,
        hides_processes: system.number("security.bsd.see_other_uids") == Some(0.0)
            && first_number(answer("USER_ID")) != Some(0.0),
    }
}

/// What `sysctl` says under each name: `name: value` on FreeBSD, `name=value` on OpenBSD.
struct Values<'a>(BTreeMap<&'a str, &'a str>);

impl<'a> Values<'a> {
    fn of(answer: &'a str) -> Self {
        let values = answer
            .lines()
            .filter_map(|line| line.split_once([':', '=']))
            .map(|(name, value)| (name.trim(), value.trim()));
        Self(values.collect())
    }

    fn numbers(&self, name: &str) -> Vec<f64> {
        self.0
            .get(name)
            .map_or_else(Vec::new, |value| numbers(value))
    }

    fn number(&self, name: &str) -> Option<f64> {
        self.numbers(name).first().copied()
    }
}

/// The numbers of a text, whatever stands between them.
fn numbers(text: &str) -> Vec<f64> {
    text.split(|character: char| !character.is_ascii_digit() && character != '.')
        .filter_map(|word| word.parse().ok())
        .collect()
}

fn first_number(text: &str) -> Option<f64> {
    numbers(text).first().copied()
}

/// The time of the CPUs by what they did, in ticks since the start of the server.
fn cpu_counters(ticks: &[f64]) -> Option<RawCpuCounters> {
    let (user, nice, system, irq, idle) = match *ticks {
        [user, nice, system, irq, idle] => (user, nice, system, irq, idle),
        // OpenBSD counts apart what its kernel waits for a lock.
        [user, nice, system, spinning, irq, idle] => (user, nice, system + spinning, irq, idle),
        _ => return None,
    };
    Some(RawCpuCounters {
        user,
        nice,
        system,
        idle,
        iowait: 0.0,
        irq,
        softirq: 0.0,
        steal: 0.0,
    })
}

fn load_average(loads: &[f64]) -> Option<HostLoadAverageSnapshot> {
    Some(HostLoadAverageSnapshot {
        m1: *loads.first()?,
        m5: loads.get(1).copied(),
        m15: loads.get(2).copied(),
    })
}

fn freebsd_memory(system: &Values) -> Option<HostMemorySnapshot> {
    let page = system.number("vm.stats.vm.v_page_size")?;
    let pages = |name: &str| system.number(name).map(|count| count * page);
    // What ZFS holds of its files, and what a version before 12 held of them by itself.
    let caches = [
        system.number("kstat.zfs.misc.arcstats.size"),
        pages("vm.stats.vm.v_cache_count"),
    ];
    Some(with_the_rest_in_use(HostMemorySnapshot {
        total_bytes: system.number("hw.physmem")?,
        used_bytes: 0.0,
        free_bytes: pages("vm.stats.vm.v_free_count")?,
        inactive_bytes: pages("vm.stats.vm.v_inactive_count"),
        cached_bytes: Some(caches.into_iter().flatten().sum()),
        buffered_bytes: system.number("vfs.bufspace"),
        slab_reclaimable_bytes: None,
        slab_unreclaimable_bytes: None,
    }))
}

fn openbsd_memory(system: &Values, vmstat: &str, systat: &str) -> Option<HostMemorySnapshot> {
    let page = count_of(vmstat, "bytes per page")?;
    Some(with_the_rest_in_use(HostMemorySnapshot {
        total_bytes: system.number("hw.physmem")?,
        used_bytes: 0.0,
        free_bytes: count_of(vmstat, "pages free")? * page,
        inactive_bytes: count_of(vmstat, "pages inactive").map(|count| count * page),
        cached_bytes: count_of(systat, "total pages").map(|count| count * page),
        buffered_bytes: None,
        slab_reclaimable_bytes: None,
        slab_unreclaimable_bytes: None,
    }))
}

/// In use is what is neither free nor given back as soon as it is needed.
fn with_the_rest_in_use(memory: HostMemorySnapshot) -> HostMemorySnapshot {
    let given_back: f64 = [
        memory.inactive_bytes,
        memory.cached_bytes,
        memory.buffered_bytes,
    ]
    .into_iter()
    .flatten()
    .sum();
    HostMemorySnapshot {
        used_bytes: (memory.total_bytes - memory.free_bytes - given_back).max(0.0),
        ..memory
    }
}

/// The number that stands before what it counts, on a line of its own.
fn count_of(answer: &str, what: &str) -> Option<f64> {
    answer
        .lines()
        .find_map(|line| line.trim().strip_suffix(what)?.trim().parse().ok())
}

/// `swapinfo -k` and `swapctl -lk`: the devices together, as Linux says it.
fn swap(answer: &str) -> Option<HostSwapSnapshot> {
    let (mut used, mut free) = (0.0, 0.0);
    for line in answer.lines() {
        let columns: Vec<&str> = line.split_whitespace().collect();
        let [device, _, used_kib, free_kib, ..] = *columns.as_slice() else {
            continue;
        };
        // The header has words there, and the last line of several devices is their sum.
        let (Ok(used_kib), Ok(free_kib)) = (used_kib.parse::<f64>(), free_kib.parse::<f64>())
        else {
            continue;
        };
        if device != "Total" {
            used += used_kib * KIB;
            free += free_kib * KIB;
        }
    }
    (used + free > 0.0).then(|| HostSwapSnapshot {
        used_bytes: used,
        free_bytes: free,
        device: Some("swap".to_string()),
    })
}

/// `df -kTi` of FreeBSD and `df -ki` of OpenBSD, where `mount` says of what kind a file system is.
fn filesystems(df: &str, mount: &str) -> Vec<HostFilesystemSnapshot> {
    let kinds: HashMap<&str, &str> = mount.lines().filter_map(kind_of_mount).collect();
    let mut lines = df.lines();
    let has_kind = lines
        .next()
        .is_some_and(|header| header.split_whitespace().nth(1) == Some("Type"));
    lines
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            // A device may have a space in its name: the columns count from the share in use.
            let share = columns.iter().position(|column| column.ends_with('%'))?;
            let number = |index: usize| columns.get(index)?.parse::<f64>().ok();
            let total = share.checked_sub(3)?;
            let device_end = if has_kind {
                total.checked_sub(1)?
            } else {
                total
            };
            let total_kib = number(total).filter(|kib| *kib > 0.0)?;
            let mountpoint = columns.get(share + 4..)?.join(" ");
            let fs_type = if has_kind {
                columns.get(device_end)
            } else {
                kinds.get(mountpoint.as_str())
            };
            let inodes = number(share + 1)
                .zip(number(share + 2))
                .filter(|(used, free)| used + free > 0.0);
            (!mountpoint.is_empty()).then(|| HostFilesystemSnapshot {
                device: columns[..device_end].join(" "),
                fs_type: fs_type.map(|kind| (*kind).to_string()),
                total_bytes: total_kib * KIB,
                used_bytes: (number(share - 2).unwrap_or(0.0) * KIB).max(0.0),
                free_bytes: (number(share - 1).unwrap_or(0.0) * KIB).max(0.0),
                inodes_used: inodes.map(|(used, _)| used),
                inodes_free: inodes.map(|(_, free)| free),
                mountpoint,
            })
        })
        .collect()
}

/// `/dev/sd0a on / type ffs (local)`.
fn kind_of_mount(line: &str) -> Option<(&str, &str)> {
    let (_, place) = line.split_once(" on ")?;
    let (mountpoint, kind) = place.rsplit_once(" type ")?;
    Some((mountpoint, kind.split_whitespace().next()?))
}

/// `netstat -ib`: a line for each interface, and one for each of its addresses, which says the same
/// again. An interface may lack an address, so its bytes are counted from the end of the line.
fn network_interfaces(answer: &str, start_time_ms: i64) -> Vec<HostNetworkInterfaceSnapshot> {
    let mut lines = answer.lines();
    let header: Vec<&str> = lines.next().unwrap_or("").split_whitespace().collect();
    let from_the_end = |name: &str| {
        let index = header.iter().position(|column| *column == name)?;
        Some(header.len() - index)
    };
    let Some((received, sent)) = from_the_end("Ibytes").zip(from_the_end("Obytes")) else {
        return Vec::new();
    };
    lines
        .filter_map(|line| {
            let columns: Vec<&str> = line.split_whitespace().collect();
            let bytes = |from_the_end: usize| {
                let index = columns.len().checked_sub(from_the_end)?;
                columns.get(index)?.parse::<f64>().ok()
            };
            // An interface that is down has a star behind its name.
            let device = columns.first()?.trim_end_matches('*');
            let is_interface = columns.get(2)?.starts_with("<Link");
            (is_interface && !INTERFACES_LEFT_OUT.contains(&driver_of(device))).then_some(
                HostNetworkInterfaceSnapshot {
                    device: device.to_string(),
                    receive_bytes: bytes(received)?,
                    transmit_bytes: bytes(sent)?,
                    start_time_ms: Some(start_time_ms),
                },
            )
        })
        .collect()
}

/// The disks of a table whose header names the two columns that count what was read and written, in
/// units of so many bytes.
fn disks_of(
    answer: &str,
    (read, written): (&str, &str),
    unit: f64,
    start_time_ms: i64,
) -> Vec<HostDiskSnapshot> {
    let mut lines = answer
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>());
    let Some((read, written)) = lines.find_map(|columns| {
        let place = |name: &str| columns.iter().position(|column| *column == name);
        place(read).zip(place(written))
    }) else {
        return Vec::new();
    };
    lines
        .filter_map(|columns| {
            let device = *columns.first()?;
            let driver = driver_of(device);
            let is_disk =
                !driver.is_empty() && driver != device && !DISKS_LEFT_OUT.contains(&driver);
            is_disk.then_some(HostDiskSnapshot {
                device: device.to_string(),
                read_bytes: scaled(columns.get(read)?)? * unit,
                write_bytes: scaled(columns.get(written)?)? * unit,
                start_time_ms: Some(start_time_ms),
            })
        })
        .collect()
}

/// A number, with or without a unit behind it.
fn scaled(text: &str) -> Option<f64> {
    let number = text.trim_end_matches(|character: char| character.is_ascii_uppercase());
    let unit = &text[number.len()..];
    let power = UNITS.iter().position(|name| *name == unit)?;
    Some(number.parse::<f64>().ok()? * UNITS[..power].iter().fold(1.0, |size, _| size * KIB))
}

/// The driver a device is called by, without its number: `em` of `em0`.
fn driver_of(device: &str) -> &str {
    let end = device.find(|character: char| character.is_ascii_digit());
    &device[..end.unwrap_or(device.len())]
}

/// The addresses of `ifconfig` by which others reach the server.
fn addresses(answer: &str) -> Vec<String> {
    answer
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            if !matches!(words.next()?, "inet" | "inet6") {
                return None;
            }
            // An address of one link has the link's name behind it.
            let address: IpAddr = words.next()?.split(['%', '/']).next()?.parse().ok()?;
            let is_reached = match address {
                IpAddr::V4(address) => !address.is_loopback(),
                IpAddr::V6(address) => !address.is_loopback() && !address.is_unicast_link_local(),
            };
            is_reached.then(|| address.to_string())
        })
        .collect()
}
