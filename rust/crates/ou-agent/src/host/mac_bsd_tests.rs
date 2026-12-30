//! Reports of macOS, FreeBSD and OpenBSD, made from what such machines answered. The answers are in
//! `tests/fixtures/host`; each file says where they come from.

use super::mac_bsd::{
    disk_usage_of, run_command, run_plainly, CommandOutput, MacBsdHost, HELD_COMMANDS,
};
use super::mac_bsd_parsers::*;
use super::shared::{network_metrics, ProblemLog};
use super::*;
use crate::test_support::LogCapture;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Usage = Result<(u64, u64, u64, f64, f64), String>;

const MAC: &str = include_str!("../../tests/fixtures/host/macos-26-apple-silicon.txt");
const FREEBSD_ZFS: &str = include_str!("../../tests/fixtures/host/freebsd-14.4-zfs.txt");
const FREEBSD_UFS: &str = include_str!("../../tests/fixtures/host/freebsd-14.4-ufs.txt");
const OPENBSD: &str = include_str!("../../tests/fixtures/host/openbsd-7.txt");

/// The answers in a file: `$ COMMAND`, what it printed, `= EXIT CODE`. The second answer to a command is the one from
/// its second call on.
fn answers(file: &str) -> HashMap<String, VecDeque<CommandOutput>> {
    let mut answers: HashMap<String, VecDeque<CommandOutput>> = HashMap::new();
    let mut open: Option<(&str, String)> = None;
    for line in file.lines() {
        if let Some((command, mut stdout)) = open.take() {
            if let Some(code) = line.strip_prefix("= ") {
                let failure = (code != "0").then(|| format!("exited with {code}"));
                let answer = CommandOutput { stdout, failure };
                answers
                    .entry(command.to_string())
                    .or_default()
                    .push_back(answer);
            } else {
                stdout.push_str(line);
                stdout.push('\n');
                open = Some((command, stdout));
            }
        } else if let Some(command) = line.strip_prefix("$ ") {
            open = Some((command, String::new()));
        }
    }
    answers
}

fn answer(file: &str, command: &str) -> String {
    let answers = answers(file).remove(command).unwrap_or_default();
    answers
        .front()
        .map(|answer| answer.stdout.clone())
        .unwrap_or_default()
}

/// What `statfs` said of `path`: its block size, blocks, free blocks and the blocks left for programs, then the path.
fn usage_in(file: &str, path: &str) -> Usage {
    let statfs = answer(file, "statfs");
    let numbers = statfs
        .lines()
        .find_map(|line| line.strip_suffix(path)?.strip_suffix(' '));
    let numbers = numbers.ok_or(format!("{path} was not to be asked"))?;
    let numbers: Vec<i64> = numbers
        .split(' ')
        .filter_map(|number| number.parse().ok())
        .collect();
    match numbers.as_slice() {
        [size, blocks, free, available] => Ok(disk_usage(
            *size as u64,
            *blocks as u64,
            *free as u64,
            (*available).max(0) as u64,
        )),
        other => Err(format!("{other:?}")),
    }
}

/// A machine that answers as the one in `file` did.
fn machine(system: System, file: &str, ask_usage: fn(&str) -> Usage) -> MacBsdHost {
    let answers = Mutex::new(answers(file));
    let run = move |program: &str, arguments: &[&str], _: Duration| {
        let command = [&[program], arguments].concat().join(" ");
        let mut answers = answers.lock();
        let known = answers.get_mut(&command);
        assert!(known.is_some(), "the machine was not asked `{command}`");
        let Some(known) = known else {
            return CommandOutput::default();
        };
        if known.len() > 1 {
            return known.pop_front().unwrap_or_default();
        }
        known.front().cloned().unwrap_or_default()
    };
    MacBsdHost::new(system, Box::new(run), ask_usage)
}

fn mac() -> MacBsdHost {
    machine(System::MacOs, MAC, |path| usage_in(MAC, path))
}

fn freebsd_with_zfs() -> MacBsdHost {
    machine(System::FreeBsd, FREEBSD_ZFS, |path| {
        usage_in(FREEBSD_ZFS, path)
    })
}

fn freebsd_with_ufs() -> MacBsdHost {
    machine(System::FreeBsd, FREEBSD_UFS, |path| {
        usage_in(FREEBSD_UFS, path)
    })
}

fn openbsd() -> MacBsdHost {
    machine(System::OpenBsd, OPENBSD, |path| usage_in(OPENBSD, path))
}

fn moment(text: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
}

fn report_at(host: &MacBsdHost, now: Instant, clock: DateTime<Utc>) -> ServerMonitorReport {
    host.report("key", "1.0.0", None, now, clock)
}

fn near(value: f64, expected: f64) -> bool {
    (value - expected).abs() < 0.005
}

#[test]
fn a_mac_gives_its_system_volume_the_usage_of_the_disk_it_is_on() -> TestResult {
    let report = report_at(&mac(), Instant::now(), moment("2026-11-06T08:45:53Z")?);
    let disks = report
        .basic_infrastructure_metrics
        .disk_metrics
        .ok_or("disks")?;
    let root = disks.iter().find(|disk| disk.disk_path == "/").ok_or("/")?;
    // `df` says that the system volume uses 74 %, as it counts neither the files of the other volumes on the disk nor
    // that they leave no more room.
    assert_eq!(root.total, 239_362_496 * 1024);
    assert_eq!(root.free, 6_290_324 * 1024);
    assert_eq!(root.used, (239_362_496 - 6_290_324) * 1024);
    assert!(
        near(root.percent_used, 97.37) && near(root.percent_free, 2.63),
        "{root:?}"
    );
    assert_eq!(
        (root.device.as_str(), root.fstype.as_str()),
        ("/dev/disk3s1s1", "apfs")
    );

    // Every other volume too, also one with a blank in its name and a share of another machine; not the images of an
    // installer and of a simulator, nor what holds no files.
    let paths: Vec<&str> = disks.iter().map(|disk| disk.disk_path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/",
            "/System/Volumes/VM",
            "/System/Volumes/Preboot",
            "/System/Volumes/Update",
            "/System/Volumes/xarts",
            "/System/Volumes/iSCPreboot",
            "/System/Volumes/Hardware",
            "/System/Volumes/Data",
            "/Volumes/Archive Disk",
            "/Volumes/Scratch",
            "/Volumes/share",
        ]
    );
    let share = disks.last().ok_or("share")?;
    assert_eq!(
        (share.device.as_str(), share.fstype.as_str()),
        ("//guest@nas.local/share", "smbfs")
    );
    assert!(near(share.percent_used, 20.0), "{share:?}");
    Ok(())
}

#[test]
fn a_mac_names_each_process_in_full_beside_its_own_command_line() -> TestResult {
    let report = report_at(&mac(), Instant::now(), moment("2026-11-06T08:45:53Z")?);
    let processes = report.processes.ok_or("processes")?;
    let described: Vec<(i32, &str, &str, &str, &str, i32)> = processes
        .iter()
        .map(|process| {
            (
                process.pid,
                process.name.as_str(),
                process.command.as_str(),
                process.username.as_str(),
                process.status.as_str(),
                process.threads,
            )
        })
        .collect();
    let helper = "/Applications/Example App.app/Contents/Frameworks/Example Helper (Renderer).app/Contents/MacOS/Example Helper (Renderer) --type=renderer --lang=en";
    let window_server =
        "/System/Library/PrivateFrameworks/SkyLight.framework/Resources/WindowServer -daemon";
    let app = "/Applications/Example App.app/Contents/MacOS/Example App";
    let node = "node /opt/orders/server.js --port 3000";
    let audio = "Core Audio Driver (MSTeamsAudioDevice.driver)";
    // The published rows of `top` have the threads of three of them.
    assert_eq!(
        described,
        [
            (32361, "Example App", app, "orders", "running", 9),
            (2309, "node", node, "orders", "blocked", 0),
            (
                53768,
                "Example Helper (Renderer)",
                helper,
                "orders",
                "idle",
                9
            ),
            (
                420,
                "WindowServer",
                window_server,
                "_windowserver",
                "sleep",
                23
            ),
            (1, "launchd", "/sbin/launchd", "root", "sleep", 0),
            (564, audio, audio, "_coreaudiod", "sleep", 0),
            (
                960,
                "redis-server",
                "redis-server 127.0.0.1:6379",
                "_redis",
                "sleep",
                0
            ),
            (901, "zombied", "", "root", "zombie", 0),
        ]
    );
    let node = &processes[1];
    assert_eq!(node.memory_bytes, 327_296 * 1024);
    assert!(near(f64::from(node.memory_percent), 1.95), "{node:?}");
    assert_eq!(
        node.create_time_ms,
        moment("2026-11-05T09:02:44Z")?.timestamp_millis()
    );
    Ok(())
}

#[test]
fn a_mac_reports_its_processors_memory_swap_space_load_network_and_itself() -> TestResult {
    let report = report_at(&mac(), Instant::now(), moment("2026-11-06T08:45:53Z")?);
    assert_eq!(report.hostname, "orders-mac.example.com");
    let metrics = report.basic_infrastructure_metrics;

    // The second sample of `top`, which is of the second between the two.
    let cpu = metrics.cpu_metrics.ok_or("cpu")?;
    assert!(near(cpu.percent_used, 61.08), "{cpu:?}");
    assert!(
        near(cpu.time_user_percent, 34.37) && near(cpu.time_system_percent, 26.71),
        "{cpu:?}"
    );
    assert!(near(cpu.time_idle_percent, 38.91), "{cpu:?}");
    assert_eq!(cpu.cores, 10);

    let memory = metrics.memory_metrics.ok_or("memory")?;
    assert_eq!(memory.total, 16 << 30);
    assert_eq!(memory.free, (6_823 + 10_683) * 16_384);
    assert_eq!(memory.available, (6_823 + 10_683 + 149_399) * 16_384);
    assert_eq!(memory.used, memory.total - memory.available);
    assert!(near(memory.percent_used, 84.08), "{memory:?}");
    assert_eq!(memory.swap_total, 8 << 30);
    assert_eq!(memory.swap_used, 7_801_206_210);
    assert_eq!(memory.swap_free, memory.swap_total - memory.swap_used);
    assert!(near(memory.swap_percent_used, 90.82), "{memory:?}");

    let load = metrics.load_metrics.ok_or("load")?;
    assert_eq!((load.load1, load.load5, load.load15), (10.95, 16.49, 23.18));

    let network = metrics.network_metrics.ok_or("network")?;
    let names: Vec<&str> = network
        .interfaces
        .iter()
        .map(|interface| interface.interface_name.as_str())
        .collect();
    assert_eq!(names, ["en0", "utun0"]);
    assert_eq!(network.interfaces[0].bytes_received, 130_153_845_750);
    assert_eq!(network.interfaces[0].bytes_sent, 4_889_256_010);
    assert_eq!(network.interfaces[1].packets_received, 2_745_934);
    assert_eq!(network.interfaces[1].bytes_sent, 456_317_460);
    assert_eq!(
        network.total_bytes_received,
        130_153_845_750 + 2_262_960_759
    );
    let sockets = (
        network.connections_total,
        network.connections_established,
        network.connections_listen,
    );
    assert_eq!(sockets, (4, 1, 2));

    let host = metrics.host_metrics.ok_or("host")?;
    assert_eq!(
        (host.platform.as_str(), host.os.as_str()),
        ("darwin", "darwin")
    );
    assert_eq!(host.platform_family, "Standalone Workstation");
    assert_eq!(host.platform_version, "26.1");
    assert_eq!(
        (host.kernel_version.as_str(), host.kernel_arch.as_str()),
        ("25.1.0", "arm64")
    );
    assert_eq!(host.host_id, "a1b2c3d4-e5f6-4789-abcd-ef0123456789");
    assert_eq!(
        host.boot_time as i64,
        moment("2026-11-04T11:16:47Z")?.timestamp()
    );
    assert_eq!(host.uptime_seconds, (45 * 60 + 29) * 60 + 6);
    assert_eq!(host.num_processes, 8);
    Ok(())
}

/// One row of the kernel's own list of processes: pid, name, threads, user, start and processor time in milliseconds,
/// and the arguments joined with blanks.
type KernelProcess = (i32, String, i32, String, i64, f64, String);

/// The kernel's list at the time of the first (0) or the second (1) report.
fn kernel_processes(file: &str, round: usize) -> Vec<KernelProcess> {
    let lists = answers(file).remove("kernel").unwrap_or_default();
    let list = lists.get(round).map_or("", |list| list.stdout.as_str());
    list.lines()
        .filter_map(|row| match row.split('\t').collect::<Vec<_>>().as_slice() {
            [pid, name, threads, user, start, time, arguments] => Some((
                pid.parse().ok()?,
                name.trim_end_matches(char::REPLACEMENT_CHARACTER)
                    .to_string(),
                threads.parse().ok()?,
                user.to_string(),
                start.parse().ok()?,
                time.parse().ok()?,
                arguments
                    .replace("\\0", " ")
                    .replace("\\n", "\n")
                    .replace("\\t", "\t"),
            )),
            _ => None,
        })
        .collect()
}

#[test]
fn freebsd_reports_each_disk_as_df_does() -> TestResult {
    let zfs = [
        "/",
        "/boot/efi",
        "/home",
        "/tmp",
        "/usr/obj",
        "/var/mail",
        "/var/audit",
        "/usr/src",
        "/var/crash",
        "/var/tmp",
        "/usr/ports",
        "/var/log",
        "/mnt/My Disk (1)",
        "/mnt/full",
        "/data/My files",
        "/export",
        "/mnt/nas",
        "/mnt/tmpfs",
        "/mnt/nullfs",
    ];
    let ufs = [
        "/",
        "/boot/efi",
        "/mnt/My Disk (1)",
        "/mnt/full",
        "/mnt/nas",
        "/mnt/tmpfs",
        "/mnt/nullfs",
    ];
    for (file, host, paths, root) in [
        (
            FREEBSD_ZFS,
            freebsd_with_zfs(),
            &zfs[..],
            ("zroot/ROOT/default", "zfs"),
        ),
        (
            FREEBSD_UFS,
            freebsd_with_ufs(),
            &ufs[..],
            ("/dev/gpt/rootfs", "ufs"),
        ),
    ] {
        let report = report_at(&host, Instant::now(), Utc::now());
        let disks = report
            .basic_infrastructure_metrics
            .disk_metrics
            .ok_or("disks")?;
        let reported: Vec<&str> = disks.iter().map(|disk| disk.disk_path.as_str()).collect();
        assert_eq!(reported, paths);
        assert_eq!((disks[0].device.as_str(), disks[0].fstype.as_str()), root);
        let nas = disks
            .iter()
            .find(|disk| disk.disk_path == "/mnt/nas")
            .ok_or("/mnt/nas")?;
        assert_eq!(
            (nas.device.as_str(), nas.fstype.as_str()),
            ("127.0.0.1:/export", "nfs")
        );

        let df = answer(file, "df -kP");
        // The size of one in memory is another one every moment.
        for disk in disks.iter().filter(|disk| disk.fstype != "tmpfs") {
            let row = df
                .lines()
                .find_map(|row| row.strip_suffix(&format!(" {}", disk.disk_path)));
            let row = row.ok_or("not in df")?.replace('%', "");
            let numbers: Vec<i64> = row
                .split_whitespace()
                .skip(1)
                .filter_map(|number| number.parse().ok())
                .collect();
            let [size, used, available, percent] = numbers[..] else {
                return Err(row.into());
            };
            let in_kib = [disk.total, disk.used, disk.free].map(|bytes| (bytes / 1024) as i64);
            // `df` ran a moment after `statfs`. It goes below 0 and over 100 % when the part that is kept back for the
            // system is in use.
            let as_df = in_kib
                .iter()
                .zip([size, used, available.max(0)])
                .all(|(kib, df)| (kib - df).abs() <= 16);
            assert!(as_df, "{row}: {in_kib:?}");
            assert!(
                (disk.percent_used - (percent as f64).min(100.0)).abs() <= 1.0,
                "{row}: {disk:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn freebsd_describes_each_process_as_the_kernel_does() -> TestResult {
    for (file, host) in [
        (FREEBSD_ZFS, freebsd_with_zfs()),
        (FREEBSD_UFS, freebsd_with_ufs()),
    ] {
        let report = report_at(&host, Instant::now(), Utc::now());
        let processes = report.processes.ok_or("processes")?;
        let mut compared = 0;
        for (pid, name, threads, user, start, _, command) in kernel_processes(file, 0) {
            // The kernel itself (0) was never listed; some others had not started or had ended.
            let Some(process) = processes.iter().find(|process| process.pid == pid) else {
                continue;
            };
            assert!(process.name.starts_with(&name), "{name}: {process:?}");
            assert_eq!(
                (&process.username, process.threads),
                (&user, threads),
                "{process:?}"
            );
            assert_eq!(process.command, command, "{process:?}");
            // `ps` does not tell when a process started that has been swapped out.
            if process.create_time_ms != 0 {
                assert_eq!(process.create_time_ms / 1000, start / 1000, "{process:?}");
            }
            compared += 1;
        }
        assert!(compared >= 40, "{compared} of {}", processes.len());

        let named = |name: &str| processes.iter().find(|process| process.name == name);
        // The process table has 19 bytes of a name, and `ps` prints the arguments joined with blanks.
        for name in [
            "Acme Order Worker With A Long Name",
            "Zähler für Aufträge",
            "orders-history-exporter",
        ] {
            assert!(
                named(name).is_some_and(|process| process.command.contains(name)),
                "{name}"
            );
        }
        let nginx = named("nginx").ok_or("nginx")?;
        assert_eq!(nginx.command, "nginx: master process /usr/local/bin/nginx");
        assert_eq!(named("threaded").ok_or("threaded")?.threads, 5);
        assert_eq!(named("sleep").ok_or("sleep")?.username, "nobody");
        assert!(processes.iter().any(|process| process.status == "zombie"));
        assert!(processes.iter().any(|process| process.status == "stop"));
        // One in the kernel has no command line.
        assert_eq!(named("syncer").ok_or("syncer")?.command, "");
    }
    Ok(())
}

#[test]
fn freebsd_reports_its_processors_memory_swap_space_network_and_itself() -> TestResult {
    let host = freebsd_with_zfs();
    let earlier = Instant::now();
    let first = report_at(&host, earlier, moment("2026-12-25T09:51:31Z")?);
    // Nothing to compare with yet.
    assert_eq!(first.basic_infrastructure_metrics.cpu_metrics, None);
    let now = earlier + Duration::from_secs(10);
    let report = report_at(&host, now, moment("2026-12-25T09:51:41Z")?);
    assert_eq!(report.hostname, "orders.example.com");

    // One of the three processors is kept busy.
    let processes = report.processes.ok_or("processes")?;
    let busy = processes
        .iter()
        .find(|process| process.name == "busy-loop")
        .ok_or("busy-loop")?;
    let time = |round| {
        let processes = kernel_processes(FREEBSD_ZFS, round);
        processes
            .iter()
            .find(|process| process.0 == busy.pid)
            .map_or(0.0, |process| process.5)
    };
    let used = (time(1) - time(0)) / 10_000.0 * 100.0;
    assert!(
        used > 90.0 && (busy.cpu_percent - used).abs() < 5.0,
        "{used}: {busy:?}"
    );
    let metrics = report.basic_infrastructure_metrics;
    let cpu = metrics.cpu_metrics.ok_or("cpu")?;
    assert_eq!((cpu.cores, cpu.per_core_percent.len()), (3, 3));
    // Of the ticks of `kern.cp_times` between the two answers.
    let each = [
        (749 + 3 + 6, 749 + 3 + 6 + 556),
        (2 + 21 + 2, 2 + 21 + 2 + 1287),
        (566 + 11 + 15, 566 + 11 + 15 + 722),
    ];
    for (percent, (busy, all)) in cpu.per_core_percent.iter().zip(each) {
        assert!(
            near(*percent, f64::from(busy) / f64::from(all) * 100.0),
            "{cpu:?}"
        );
    }
    assert!(
        near(
            cpu.percent_used,
            cpu.per_core_percent.iter().sum::<f64>() / 3.0
        ),
        "{cpu:?}"
    );
    let shares = cpu.time_user_percent
        + cpu.time_nice_percent
        + cpu.time_system_percent
        + cpu.time_irq_percent
        + cpu.time_idle_percent;
    assert!(
        near(shares, 100.0) && cpu.time_user_percent > 30.0,
        "{cpu:?}"
    );

    let memory = metrics.memory_metrics.ok_or("memory")?;
    assert_eq!(memory.total, 1_031_213_056);
    assert_eq!(memory.free, 7_116 * 4096);
    assert_eq!(memory.available, (7_116 + 1_033 + 150_699) * 4096);
    assert_eq!(memory.used, memory.total - memory.available);
    assert_eq!(memory.buffers, 53_326_336);
    // Two devices.
    assert_eq!(memory.swap_total, (1_048_576 + 262_144) * 1024);
    assert_eq!(memory.swap_used, (40_064 + 40_408) * 1024);
    assert!(near(memory.swap_percent_used, 6.14), "{memory:?}");

    let network = metrics.network_metrics.ok_or("network")?;
    assert_eq!(network.interfaces.len(), 1);
    assert_eq!(network.interfaces[0].interface_name, "vtnet0");
    assert_eq!(
        (network.total_bytes_received, network.total_bytes_sent),
        (1844, 1940)
    );
    assert_eq!(
        (network.total_packets_received, network.total_packets_sent),
        (9, 16)
    );
    assert!(network.connections_listen > 0 && network.connections_established > 0);
    assert!(network.connections_total > network.connections_listen);

    let load = metrics.load_metrics.ok_or("load")?;
    assert_eq!((load.load1, load.load5, load.load15), (0.73, 0.28, 0.11));
    let host = metrics.host_metrics.ok_or("host")?;
    assert_eq!(
        (host.platform.as_str(), host.os.as_str()),
        ("freebsd", "freebsd")
    );
    assert_eq!(host.platform_version, "14.4-release");
    assert_eq!(
        (host.kernel_version.as_str(), host.kernel_arch.as_str()),
        ("14.4-release", "amd64")
    );
    assert_eq!(host.host_id, "ac561237-e55f-4b08-8b82-06cb62b01f83");
    assert_eq!((host.boot_time, host.uptime_seconds), (1_798_192_181, 120));
    assert_eq!(host.num_processes, 47);
    Ok(())
}

#[test]
fn the_first_report_has_the_usage_of_the_processors_since_the_agent_started() {
    let host = freebsd_with_zfs();
    host.read_cpu_ticks();
    let report = report_at(&host, Instant::now(), Utc::now());
    let cpu = report.basic_infrastructure_metrics.cpu_metrics;
    assert!(cpu.is_some_and(|cpu| cpu.percent_used > 30.0 && cpu.percent_used < 40.0));
}

#[test]
fn a_process_that_freebsd_has_swapped_out_keeps_its_start_and_used_no_time() -> TestResult {
    let numbers = Mutex::new(VecDeque::from([
        "77 4096 10:00.00 I     1 Fri Dec 25 08:00:00 2026 root\n",
        "77    4 0:00.00 IW     1 -                        root\n",
        "77 4096 10:03.00 S     1 Fri Dec 25 08:00:00 2026 root\n",
    ]));
    let run = move |_: &str, arguments: &[&str], _: Duration| CommandOutput {
        stdout: if arguments.contains(&"rss=") {
            numbers.lock().pop_front().unwrap_or_default().to_string()
        } else if arguments.contains(&"ucomm=") {
            "77 orders\n".to_string()
        } else {
            String::new()
        },
        failure: None,
    };
    let host = MacBsdHost::new(System::FreeBsd, Box::new(run), |path| Err(path.to_string()));
    let begin = Instant::now();
    for (seconds, percent) in [(0, 0.0), (30, 0.0), (60, 10.0)] {
        let report = report_at(&host, begin + Duration::from_secs(seconds), Utc::now());
        let processes = report.processes.ok_or("processes")?;
        assert_eq!(
            processes[0].create_time_ms,
            moment("2026-12-25T08:00:00Z")?.timestamp_millis()
        );
        assert!(
            near(processes[0].cpu_percent, percent),
            "{seconds}: {processes:?}"
        );
    }
    Ok(())
}

#[test]
fn an_openbsd_server_is_reported_with_all_its_parts() -> TestResult {
    let host = openbsd();
    let earlier = Instant::now();
    let _ = report_at(&host, earlier, moment("2026-12-25T07:59:50Z")?);
    let now = earlier + Duration::from_secs(10);
    let report = report_at(&host, now, moment("2026-12-25T08:00:00Z")?);
    assert_eq!(report.hostname, "orders.example.com");

    let processes = report.processes.ok_or("processes")?;
    let described: Vec<(i32, &str, &str, &str, &str, f64)> = processes
        .iter()
        .map(|process| {
            (
                process.pid,
                process.name.as_str(),
                process.command.as_str(),
                process.username.as_str(),
                process.status.as_str(),
                process.cpu_percent.round(),
            )
        })
        .collect();
    let python = "/usr/local/bin/python3 /opt/orders/worker.py";
    let exporter = "/usr/local/bin/orders-history-exporter-v2 --port 9100";
    let worker = "/opt/acme tools/bin/Acme Order Worker 86400";
    assert_eq!(
        described,
        [
            (4022, "python3.12", python, "_orders", "running", 150.0),
            (
                4021,
                "orders-history-exporter-v2",
                exporter,
                "_orders",
                "sleep",
                10.0
            ),
            (231, "httpd", "httpd: parent", "root", "sleep", 0.0),
            (4023, "Acme Order Worker", worker, "nobody", "stop", 0.0),
            (1, "init", "/sbin/init", "root", "sleep", 0.0),
            (1977, "sh", "", "root", "zombie", 0.0),
        ]
    );
    assert_eq!(
        processes[4].create_time_ms,
        moment("2026-12-24T08:00:00Z")?.timestamp_millis()
    );

    let metrics = report.basic_infrastructure_metrics;
    let cpu = metrics.cpu_metrics.ok_or("cpu")?;
    assert_eq!((cpu.cores, cpu.per_core_percent.len()), (4, 0));
    let shares = [
        (cpu.percent_used, 90.0),
        (cpu.time_user_percent, 50.0),
        (cpu.time_nice_percent, 10.0),
        (cpu.time_system_percent, 25.0),
        (cpu.time_irq_percent, 5.0),
        (cpu.time_idle_percent, 10.0),
    ];
    assert!(
        shares
            .iter()
            .all(|(share, expected)| near(*share, *expected)),
        "{cpu:?}"
    );

    let memory = metrics.memory_metrics.ok_or("memory")?;
    assert_eq!(memory.total, 507_163 * 4096);
    assert_eq!(memory.free, 204_800 * 4096);
    assert_eq!(memory.cached, 300 << 20);
    assert_eq!(memory.available, (204_800 + 51_200) * 4096 + (300 << 20));
    assert!(near(memory.percent_used, 34.38), "{memory:?}");
    assert_eq!((memory.swap_total, memory.swap_used), (1 << 30, 128 << 20));
    assert!(near(memory.swap_percent_used, 12.5), "{memory:?}");

    let disks = metrics.disk_metrics.ok_or("disks")?;
    let disks: Vec<(&str, &str, f64)> = disks
        .iter()
        .map(|disk| {
            (
                disk.disk_path.as_str(),
                disk.fstype.as_str(),
                disk.percent_used.round(),
            )
        })
        .collect();
    assert_eq!(
        disks,
        [
            ("/", "ffs", 53.0),
            ("/home", "ffs", 53.0),
            ("/mnt/My Files (old)", "ffs", 100.0),
            ("/mnt/nas", "nfs", 25.0),
        ]
    );

    let network = metrics.network_metrics.ok_or("network")?;
    let em0 = network.interfaces.first().ok_or("em0")?;
    assert_eq!(
        (network.interfaces.len(), em0.interface_name.as_str()),
        (2, "em0")
    );
    assert_eq!(
        (em0.bytes_received, em0.bytes_sent),
        (40_000_000, 20_000_000)
    );
    assert_eq!((em0.packets_received, em0.packets_sent), (50_000, 40_000));
    assert_eq!((em0.errors_in, em0.errors_out), (3, 1));
    assert_eq!((em0.drops_in, em0.drops_out), (4, 2));
    assert_eq!(network.total_bytes_received, 40_024_000);
    let sockets = (
        network.connections_total,
        network.connections_established,
        network.connections_listen,
    );
    assert_eq!(sockets, (3, 1, 1));

    let load = metrics.load_metrics.ok_or("load")?;
    assert_eq!((load.load1, load.load5, load.load15), (1.1, 0.9, 0.7));
    let host = metrics.host_metrics.ok_or("host")?;
    assert_eq!(
        (host.platform.as_str(), host.platform_version.as_str()),
        ("openbsd", "7.8")
    );
    assert_eq!(
        (host.os.as_str(), host.kernel_arch.as_str()),
        ("openbsd", "amd64")
    );
    assert_eq!(host.host_id, "4c4c4544-0042-3510-8051-b4c04f4d3532");
    assert_eq!(
        (host.boot_time, host.uptime_seconds),
        (1_798_099_200, 24 * 60 * 60)
    );
    assert_eq!(host.num_processes, 6);
    Ok(())
}

#[test]
fn what_cannot_be_read_is_left_out_and_the_log_says_so_once() -> TestResult {
    let logs = LogCapture::start()?;
    let run = |program: &str, _: &[&str], _: Duration| CommandOutput {
        stdout: String::new(),
        failure: Some(format!("spawn {program} failed")),
    };
    for system in [System::MacOs, System::FreeBsd, System::OpenBsd] {
        let host = MacBsdHost::new(system, Box::new(run), |path| Err(path.to_string()));
        host.read_cpu_ticks();
        for _ in 0..2 {
            let report = report_at(&host, Instant::now(), moment("2026-12-25T08:00:00Z")?);
            let metrics = report.basic_infrastructure_metrics;
            assert!(
                metrics.cpu_metrics.is_none(),
                "{system:?}: {:?}",
                metrics.cpu_metrics
            );
            assert!(
                metrics.memory_metrics.is_none(),
                "{system:?}: {:?}",
                metrics.memory_metrics
            );
            assert!(
                metrics.disk_metrics.is_none(),
                "{system:?}: {:?}",
                metrics.disk_metrics
            );
            assert!(
                metrics.network_metrics.is_none(),
                "{system:?}: {:?}",
                metrics.network_metrics
            );
            assert!(
                metrics.load_metrics.is_none(),
                "{system:?}: {:?}",
                metrics.load_metrics
            );
            assert!(
                report.processes.is_none(),
                "{system:?}: {:?}",
                report.processes
            );
            assert_eq!(report.hostname, "unknown");
        }
    }
    let text = logs.text()?;
    for (reason, systems) in [("spawn sw_vers failed", 1), ("spawn mount failed", 3)] {
        assert_eq!(text.matches(reason).count(), systems, "{reason}: {text}");
    }
    for part in [
        "the disks",
        "the memory",
        "the processes",
        "the usage of the processors",
    ] {
        let line = format!("what=\"{part}\" reason=the report is sent without it");
        assert_eq!(text.matches(&line).count(), 3, "{line}: {text}");
    }
    Ok(())
}

#[test]
fn a_problem_is_logged_when_it_begins_changes_and_ends() {
    let problems = ProblemLog::default();
    let problem = |text: &str| Some(text.to_string());
    assert!(problems.note("the usage of a disk", problem("/Volumes/share: no answer")));
    assert!(!problems.note("the usage of a disk", problem("/Volumes/share: no answer")));
    assert!(problems.note("the usage of a disk", problem("/Volumes/other: no answer")));
    assert!(problems.note("the usage of a disk", None));
    assert!(!problems.note("the usage of a disk", None));
}

#[test]
fn a_share_without_its_server_holds_up_neither_the_report_nor_the_other_disks() -> TestResult {
    static SERVER_IS_GONE: Mutex<()> = Mutex::new(());
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let logs = LogCapture::start()?;
    let mut host = machine(System::MacOs, MAC, |path| {
        if path == "/Volumes/share" {
            ASKED.fetch_add(1, Ordering::SeqCst);
            drop(SERVER_IS_GONE.lock());
        }
        usage_in(MAC, path)
    });
    host.disk_limit = Duration::from_millis(500);
    let paths = || {
        let report = report_at(&host, Instant::now(), Utc::now());
        let disks = report
            .basic_infrastructure_metrics
            .disk_metrics
            .unwrap_or_default();
        disks
            .into_iter()
            .map(|disk| disk.disk_path)
            .collect::<Vec<_>>()
    };

    let gone = SERVER_IS_GONE.lock();
    for _ in 0..2 {
        let answered = paths();
        assert_eq!(answered.len(), 10, "{answered:?}");
        assert!(!answered.iter().any(|path| path == "/Volumes/share"));
    }
    // Whoever asks is held by the system, so it is asked only once.
    assert_eq!(ASKED.load(Ordering::SeqCst), 1);
    assert_eq!(logs.text()?.matches("/Volumes/share: no answer").count(), 1);

    drop(gone);
    let limit = Instant::now() + Duration::from_secs(10);
    while paths().len() < 11 {
        assert!(
            Instant::now() < limit,
            "the share answers again: {:?}",
            paths()
        );
    }
    assert!(logs
        .text()?
        .contains("The agent can read this again what=\"the usage of a disk\""));
    Ok(())
}

#[test]
fn the_disks_of_the_machine_are_reported_when_a_share_holds_up_mount() -> TestResult {
    let logs = LogCapture::start()?;
    let file = MAC.replace(
        "$ mount\n",
        "$ mount\n= 1\n\n$ mount -t nonfs,smbfs,afpfs,webdav,ftp\n",
    );
    let host = machine(System::MacOs, &file, |path| usage_in(MAC, path));
    let report = report_at(&host, Instant::now(), Utc::now());
    let disks = report
        .basic_infrastructure_metrics
        .disk_metrics
        .ok_or("disks")?;
    assert!(disks
        .iter()
        .any(|disk| disk.disk_path == "/" && near(disk.percent_used, 97.37)));
    assert!(logs
        .text()?
        .contains("what=\"the shares of other machines\" reason=exited with 1"));
    Ok(())
}

#[test]
fn of_two_file_systems_at_one_path_the_later_one_is_reported() {
    let mounts = parse_mounts(
        "/dev/ada1p1 on /mnt/data (ufs, local, soft-updates)\ntank/data on /mnt/data (zfs, local, nfsv4acls)\n",
        System::FreeBsd,
    );
    let mounts: Vec<(&str, &str, &str)> = mounts
        .iter()
        .map(|mount| {
            (
                mount.device.as_str(),
                mount.path.as_str(),
                mount.fstype.as_str(),
            )
        })
        .collect();
    assert_eq!(mounts, [("tank/data", "/mnt/data", "zfs")]);
}

#[test]
fn the_usage_of_the_processors_is_that_since_the_last_reading() -> TestResult {
    let read = |text: &str| parse_cpu_ticks(text, System::FreeBsd);
    // Two processors: the first had 80 of 100 ticks to do since then, the second 20.
    let earlier = read("700 100 150 50 9000 10 0 0 0 5000");
    let now = read("760 100 165 55 9020 10 0 20 0 5080");
    let cpu = cpu_metrics(&earlier, &now, 2).ok_or("cpu")?;
    assert!(near(cpu.percent_used, 50.0), "{cpu:?}");
    assert_eq!(cpu.per_core_percent, [80.0, 20.0]);
    assert!(
        near(cpu.time_user_percent, 30.0) && near(cpu.time_system_percent, 17.5),
        "{cpu:?}"
    );
    assert!(
        near(cpu.time_irq_percent, 2.5) && near(cpu.time_idle_percent, 50.0),
        "{cpu:?}"
    );

    // Nothing is said of a time without an earlier reading, or in which no tick passed, or a counter went back.
    assert_eq!(cpu_metrics(&[], &now, 2), None);
    assert_eq!(cpu_metrics(&now, &now, 2), None);
    assert_eq!(cpu_metrics(&now, &earlier, 2), None);
    assert!(read("bad").is_empty());
    Ok(())
}

#[test]
fn the_network_has_the_faults_of_an_interface_and_none_without_traffic() {
    let mut interfaces = Vec::new();
    add_interfaces(
        "\
Name    Mtu Network       Address              Ipkts Ierrs Idrop     Ibytes    Opkts Oerrs     Obytes  Coll  Drop
vtnet0 1500 <Link#1>      52:54:00:12:34:56     1000     3     4     500000      800     1     250000     0     2
vtnet0    - 192.0.2.0/24  192.0.2.10             990     -     -     490000      790     -     240000     -     -
vtnet1* 1500 <Link#2>     52:54:00:12:34:57        0     0     0          0        0     0          0     0     0
lo0   16384 <Link#3>      lo0                    500     0     0      50000      500     0      50000     0     0
",
        &mut interfaces,
    );
    let network = network_metrics(network_interfaces(&interfaces));
    assert_eq!(
        network.interfaces,
        [NetworkInterfaceMetrics {
            interface_name: "vtnet0".to_string(),
            bytes_received: 500_000,
            bytes_sent: 250_000,
            packets_received: 1000,
            packets_sent: 800,
            errors_in: 3,
            errors_out: 1,
            drops_in: 4,
            drops_out: 2,
        }]
    );
    assert_eq!(
        (network.total_bytes_received, network.total_packets_sent),
        (500_000, 800)
    );
}

#[test]
fn a_host_without_a_real_id_or_start_has_none() {
    let zero = "      \"IOPlatformUUID\" = \"00000000-0000-0000-0000-000000000000\"\n";
    assert_eq!(parse_platform_uuid(zero), None);
    assert_eq!(parse_platform_uuid("no id here"), None);
    assert_eq!(parse_boot_time(""), None);
}

#[test]
fn a_mac_whose_top_took_one_sample_only_has_no_usage_of_its_processors() {
    let first = MAC.split("CPU usage: 34.37%").next().unwrap_or_default();
    assert_eq!(parse_top(first), None);
    // Hundredths are printed as a number of their own.
    let twice = "CPU usage: 1.1% user, 1.1% sys, 97.98% idle\nCPU usage: 5.4% user, 0.61% sys, 94.35% idle\n";
    let top = parse_top(twice).unwrap_or_default();
    assert!(
        near(top.user_percent, 5.04) && near(top.system_percent, 0.61),
        "{top:?}"
    );
    assert!(
        near(top.idle_percent, 94.35) && top.threads.is_empty(),
        "{top:?}"
    );
}

#[test]
fn a_command_of_the_system_or_one_that_has_ended_has_no_command_line() {
    for (printed, name, expected) in [
        ("[kernel]", "kernel", ""),
        ("(sh)", "sh", ""),
        ("<defunct>", "zombied", ""),
        (
            "nginx: master process /usr/local/sbin/nginx (nginx)",
            "nginx",
            "nginx: master process /usr/local/sbin/nginx",
        ),
        ("/opt/tool (old)", "tool (old)", "/opt/tool (old)"),
        ("(cd /tmp; sleep 1)", "sh", "(cd /tmp; sleep 1)"),
    ] {
        assert_eq!(command_line(printed, name), expected, "{printed}");
    }
}

#[test]
fn a_long_name_is_completed_from_the_program_or_its_script_only() {
    let name = |in_table: &str, first: Option<&str>, command: &str| {
        whole_name(in_table, 19, first, command)
    };
    let script = "/usr/local/bin/python3 /opt/orders/history-collector-nightly.py --once";
    assert_eq!(
        name("history-collector-n", None, script),
        "history-collector-nightly.py"
    );
    // The table cut it at a blank, or in the middle of a letter.
    let long = "/opt/acme tools/Acme Order Workers Of Night";
    assert_eq!(
        name("Acme Order Workers", Some(long), long),
        "Acme Order Workers Of Night"
    );
    let german = "/opt/Zähler für Größen";
    assert_eq!(
        name("Zähler für Gr\u{fffd}", Some(german), german),
        "Zähler für Größen"
    );
    // A title with options in it, and a program that calls itself something else.
    let title = "/usr/local/lib/chromium-browser/chromium-browser-stable --type=renderer --lang=en";
    assert_eq!(
        name("chromium-browser-st", Some(title), title),
        "chromium-browser-stable"
    );
    assert_eq!(
        name("orders-history-expo", Some("java"), "java -jar x"),
        "orders-history-expo"
    );
    assert_eq!(
        name(
            "nginx",
            Some("nginx: master process"),
            "nginx: master process"
        ),
        "nginx"
    );
}

#[test]
fn a_watched_process_is_found_by_its_name_in_letters_of_any_alphabet() {
    let process = |pid: i32, name: &str| ServerProcess {
        pid,
        name: name.to_string(),
        ..ServerProcess::default()
    };
    let watched = normalize_watched_processes(&WatchedProcesses {
        names: vec!["ZÄHLER für Aufträge".to_string()],
        ..WatchedProcesses::default()
    });
    let listed = vec![
        process(1, "init"),
        process(2, "sh"),
        process(3, "Zähler für Aufträge"),
    ];
    let selected = select_top_and_watched_processes(listed, Some(&watched), 1);
    assert_eq!(
        selected
            .iter()
            .map(|process| process.pid)
            .collect::<Vec<_>>(),
        [1, 3]
    );
}

#[cfg(unix)]
#[test]
fn a_command_that_does_not_end_is_stopped_at_its_time_limit() {
    let started = Instant::now();
    let limit = Duration::from_millis(150);
    let output = run_plainly(System::FreeBsd, "/bin/sh", &["-c", "exec sleep 10"], limit);
    assert_eq!(
        output.failure.as_deref(),
        Some("/bin/sh timed out after 0s")
    );
    assert!(started.elapsed() < Duration::from_secs(2));
}

#[cfg(unix)]
#[test]
fn a_command_that_fails_keeps_what_it_printed() {
    let output = run_plainly(
        System::FreeBsd,
        "/bin/sh",
        &["-c", "echo hw.ncpu: 4; echo unknown oid >&2; exit 1"],
        Duration::from_secs(5),
    );
    assert_eq!(output.stdout, "hw.ncpu: 4\n");
    assert!(
        output
            .failure
            .as_ref()
            .is_some_and(|text| text.contains("unknown oid")),
        "{output:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_command_that_the_system_still_holds_is_not_started_again() {
    let command = || {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", "echo done; exit 0 # held"]);
        command
    };
    let line = format!("{:?}", command());
    HELD_COMMANDS.lock().insert(line.clone());
    let held = run_command(command(), Duration::from_secs(5));
    assert!(held.stdout.is_empty() && held.failure.is_some(), "{held:?}");
    HELD_COMMANDS.lock().remove(&line);
    assert_eq!(
        run_command(command(), Duration::from_secs(5)).stdout,
        "done\n"
    );
}

#[cfg(unix)]
#[test]
fn commands_print_in_english_with_dates_in_utc() {
    let print = "echo ${LC_ALL-none} ${LC_CTYPE-none} ${LC_TIME-none} $TZ";
    let printed = |system| {
        let limit = Duration::from_secs(5);
        run_plainly(system, "/bin/sh", &["-c", print], limit).stdout
    };
    assert_eq!(printed(System::MacOs), "none en_US.UTF-8 C UTC\n");
    assert!(printed(System::FreeBsd).starts_with("C "));
}

#[cfg(unix)]
#[test]
fn the_usage_of_a_disk_comes_from_the_system_itself() -> TestResult {
    let (total, free, used, percent_used, _) = disk_usage_of("/")?;
    assert!(
        total > 0 && free <= total && used <= total,
        "{total} {free} {used}"
    );
    assert!((0.0..=100.0).contains(&percent_used));
    assert!(disk_usage_of("/nowhere/at/all").is_err());
    Ok(())
}
