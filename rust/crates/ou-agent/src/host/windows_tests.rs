//! The report of a Windows server, from rows as its management classes answer them and values as its API gives them.

use super::shared::{Questions, Sender};
use super::windows_host::{
    next_load, unix_ms, Answers, CpuTimes, Edition, Memory, Process, Volume, WindowsHost,
};
use super::*;
use crate::test_support::LogCapture;
use serde::de::DeserializeOwned;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;

/// Units of 100 ns in a second.
const SECOND: u64 = 10_000_000;

fn rows<T: DeserializeOwned>(rows: serde_json::Value) -> serde_json::Result<Vec<T>> {
    serde_json::from_value(rows)
}

fn volume(path: &str, file_system: &str, total: u64, free: u64) -> Volume {
    Volume {
        path: path.to_string(),
        file_system: file_system.to_string(),
        total,
        free,
    }
}

/// What a database server answers `seconds` after the first time.
fn database_server(seconds: u64) -> serde_json::Result<Answers> {
    // One processor: its name, and how much of the time it was idle, handled interrupts and their deferred calls.
    let processor = |name: &str, idle: u64, interrupts: u64, deferred_calls: u64| {
        let spent = |share: u64| 7 * SECOND + seconds * SECOND * share / 1000;
        json!({
            "Name": name,
            "PercentIdleTime": spent(idle),
            "PercentInterruptTime": spent(interrupts),
            "PercentDPCTime": spent(deferred_calls),
            "Timestamp_Sys100NS": 133_800_000_000_000_000 + seconds * SECOND,
        })
    };
    let process = |pid: u32, name: &str, cpu_share: f64, memory_bytes: u64, user: &str| Process {
        pid,
        name: name.to_string(),
        threads: 12,
        started_ms: 1_798_100_000_000 + i64::from(pid),
        cpu_seconds: 40.0 + seconds as f64 * cpu_share,
        memory_bytes,
        user: user.to_string(),
    };
    Ok(Answers {
        hostname: "production-database-eu-01".to_string(),
        machine_id: "9F8C7B6A-5D4E-4321-89AB-CDEF01234567".to_string(),
        edition: Some(Edition {
            product_name: "Windows Server 2022 Datacenter".to_string(),
            release: "21H2".to_string(),
            version: [10, 0, 20348, 2700],
            product_type: "ServerNT".to_string(),
        }),
        uptime: Duration::from_millis(86_400_250 + seconds * 1000),
        processor_count: 3,
        cpu_times: Some(CpuTimes {
            idle: 900 * SECOND + seconds * SECOND * 2300 / 1000,
            kernel: 1000 * SECOND + seconds * SECOND * 2700 / 1000,
            user: 300 * SECOND + seconds * SECOND * 1300 / 1000,
        }),
        processors: rows(json!([
            processor("1,0", 0, 0, 0),
            processor("0,10", 1000, 0, 0),
            processor("0,0", 800, 10, 5),
            processor("0,1", 500, 0, 0),
            processor("0,_Total", 700, 4, 2),
            processor("_Total", 575, 3, 2),
        ]))?,
        memory: Some(Memory {
            total: 16 * GIB,
            available: 4 * GIB,
        }),
        page_files: rows(json!([
            {"AllocatedBaseSize": 4096, "CurrentUsage": 1024},
            {"AllocatedBaseSize": 4096, "CurrentUsage": 512},
        ]))?,
        load: Some(LoadMetrics {
            load1: 2.5,
            load5: 1.25,
            load15: 0.5,
        }),
        volumes: Some(vec![
            volume(r"C:\Mounts\Data\", "ReFS", 500 * GIB, 50 * GIB),
            volume("Z:", "NTFS", 1000 * GIB, 250 * GIB),
            volume("E:", "UDF", 5 * GIB, 0),
            volume("C:", "NTFS", 100 * GIB, 40 * GIB),
        ]),
        disk_counters: rows(json!([
            {
                "Name": "C:", "DiskReadBytesPersec": 7_000_000_000_u64, "DiskWriteBytesPersec": 6_000,
                "DiskReadsPersec": 500, "DiskWritesPersec": 400,
            },
            {
                "Name": r"C:\mounts\data", "DiskReadBytesPersec": 30, "DiskWriteBytesPersec": 20,
                "DiskReadsPersec": 3, "DiskWritesPersec": 2,
            },
            {
                "Name": "_Total", "DiskReadBytesPersec": 7_000_000_030_u64, "DiskWriteBytesPersec": 6_020,
                "DiskReadsPersec": 503, "DiskWritesPersec": 402,
            },
        ]))?,
        processes: vec![
            Process {
                name: "[System Process]".to_string(),
                threads: 4,
                ..Process::default()
            },
            process(4, "System", 0.1, 3 * MIB, "S-1-5-18"),
            process(688, "csrss.exe", 0.0, 5 * MIB, ""),
            process(2210, "sqlservr.exe", 1.7, 4 * GIB, "S-1-5-21-1-2-3-1104"),
        ],
        command_lines: rows(json!([
            {"ProcessId": 0, "CommandLine": null},
            {"ProcessId": 4, "CommandLine": null},
            {"ProcessId": 688, "CommandLine": null},
            {
                "ProcessId": 2210,
                "CommandLine": "\"C:\\Program Files\\SQL Server\\Binn\\sqlservr.exe\" -sORDERS ",
            },
        ]))?,
        users: HashMap::from([
            ("S-1-5-18".to_string(), r"NT AUTHORITY\SYSTEM".to_string()),
            (
                "S-1-5-21-1-2-3-1104".to_string(),
                r"EXAMPLE\sql-orders".to_string(),
            ),
        ]),
        adapters: Some(rows(json!([
            adapter("Ethernet 2", 1),
            adapter("Ethernet 2-Example Packet Filter-0000", 1),
            adapter("Backup", 0),
        ]))?),
        shown_adapters: rows(json!([{"Name": "Ethernet 2"}, {"Name": "Backup"}]))?,
        // A closed one, two that listen, three with a connection, one that has ended and one that is only bound.
        connections: rows(json!([
            {"State": 1}, {"State": 2}, {"State": 2}, {"State": 5}, {"State": 5}, {"State": 5},
            {"State": 11}, {"State": 100},
        ]))?,
        udp_sockets: rows(json!([{"LocalPort": 53}, {"LocalPort": 123}]))?,
        ..Answers::default()
    })
}

fn adapter(name: &str, carried: u64) -> serde_json::Value {
    json!({
        "Name": name,
        "InterfaceDescription": "Example Network Adapter",
        "ReceivedBytes": 1_000_000 * carried,
        "SentBytes": 500_000 * carried,
        "ReceivedUnicastPackets": 900 * carried,
        "ReceivedMulticastPackets": 90 * carried,
        "ReceivedBroadcastPackets": 9 * carried,
        "SentUnicastPackets": 400 * carried,
        "SentMulticastPackets": 40 * carried,
        // Not every driver counts them all.
        "SentBroadcastPackets": null,
        "ReceivedPacketErrors": carried,
        "OutboundPacketErrors": 2 * carried,
        "ReceivedDiscardedPackets": 3 * carried,
        "OutboundDiscardedPackets": 4 * carried,
    })
}

fn report(
    host: &WindowsHost,
    answers: &Answers,
    watched: Option<&WatchedProcesses>,
    now: Instant,
) -> ServerMonitorReport {
    let clock = DateTime::from_timestamp(1_798_200_000, 0).unwrap_or_default();
    let sender = Sender {
        secret_key: "k",
        agent_version: "1.2.3",
        clock,
    };
    host.report(sender, answers, watched, now)
}

/// The second of two reports, 30 seconds apart.
fn second_report() -> serde_json::Result<ServerMonitorReport> {
    let host = WindowsHost::default();
    let start = Instant::now();
    report(&host, &database_server(0)?, None, start);
    let later = start + Duration::from_secs(30);
    Ok(report(&host, &database_server(30)?, None, later))
}

#[test]
fn windows_reports_its_processors_memory_page_files_and_load() -> TestResult {
    let metrics = second_report()?.basic_infrastructure_metrics;
    let cpu = metrics.cpu_metrics.ok_or("no usage of the processors")?;
    let rounded = |value: f64| (value * 1000.0).round() / 1000.0;
    assert_eq!(rounded(cpu.percent_used), 42.5);
    assert_eq!(rounded(cpu.time_user_percent), 32.5);
    assert_eq!(rounded(cpu.time_idle_percent), 57.5);
    // The kernel's 10 % have the interrupts in them.
    assert_eq!(rounded(cpu.time_system_percent), 9.625);
    assert_eq!(rounded(cpu.time_irq_percent), 0.25);
    assert_eq!(rounded(cpu.time_soft_irq_percent), 0.125);
    // In the order of their groups and numbers; the sums are no processors.
    let each: Vec<f64> = cpu.per_core_percent.iter().copied().map(rounded).collect();
    assert_eq!(each, [20.0, 50.0, 0.0, 100.0]);
    assert_eq!(cpu.cores, 4);

    let memory = metrics.memory_metrics.ok_or("no memory")?;
    assert_eq!(
        [memory.total, memory.used, memory.free, memory.available],
        [16 * GIB, 12 * GIB, 4 * GIB, 4 * GIB]
    );
    assert_eq!([memory.percent_used, memory.percent_free], [75.0, 25.0]);
    assert_eq!(
        [memory.swap_total, memory.swap_used, memory.swap_free],
        [8 * GIB, 1536 * MIB, 6656 * MIB]
    );
    assert_eq!(memory.swap_percent_used, 18.75);

    let load = metrics.load_metrics.ok_or("no load")?;
    assert_eq!([load.load1, load.load5, load.load15], [2.5, 1.25, 0.5]);
    Ok(())
}

#[test]
fn windows_reports_every_volume_at_a_letter_or_a_folder() -> TestResult {
    let metrics = second_report()?.basic_infrastructure_metrics;
    let disks = metrics.disk_metrics.ok_or("no disks")?;
    let listed: Vec<_> = disks
        .iter()
        .map(|disk| {
            assert_eq!(disk.device, disk.disk_path);
            assert_eq!(disk.used + disk.free, disk.total);
            (
                disk.disk_path.as_str(),
                disk.fstype.as_str(),
                disk.percent_used,
                [
                    disk.read_bytes,
                    disk.write_bytes,
                    disk.read_count,
                    disk.write_count,
                ],
            )
        })
        .collect();
    // The disc in `E:` is always full.
    assert_eq!(
        listed,
        [
            ("C:", "NTFS", 60.0, [7_000_000_000, 6_000, 500, 400]),
            ("Z:", "NTFS", 75.0, [0; 4]),
            (r"C:\Mounts\Data\", "ReFS", 90.0, [30, 20, 3, 2]),
        ]
    );
    Ok(())
}

#[test]
fn the_folders_of_volumes_are_read_from_the_paths_of_their_rows() -> TestResult {
    let mount_points = rows(json!([
        {"Directory": r#"Win32_Directory.Name="C:\\""#},
        {"Directory": r#"Win32_Directory.Name="C:\\Mounts\\Data""#},
        {"Directory": r#"\\HOST\ROOT\CIMV2:Win32_Directory.Name="D:\\Kunden Akten\\Büro""#},
        {"Directory": "Win32_Directory"},
    ]))?;
    let answers = Answers {
        mount_points,
        ..Answers::default()
    };
    assert_eq!(
        answers.folders(),
        [r"C:\Mounts\Data\", r"D:\Kunden Akten\Büro\"]
    );
    Ok(())
}

#[test]
fn windows_reports_its_network_and_connections() -> TestResult {
    let metrics = second_report()?.basic_infrastructure_metrics;
    let network = metrics.network_metrics.ok_or("no network")?;
    // Neither the filter of the first adapter nor the one that carried nothing.
    assert_eq!(network.interfaces.len(), 1);
    let ethernet = &network.interfaces[0];
    assert_eq!(ethernet.interface_name, "Ethernet 2");
    assert_eq!(
        [ethernet.packets_received, ethernet.packets_sent],
        [999, 440]
    );
    assert_eq!([ethernet.errors_in, ethernet.errors_out], [1, 2]);
    assert_eq!([ethernet.drops_in, ethernet.drops_out], [3, 4]);
    assert_eq!(network.total_bytes_received, 1_000_000);
    assert_eq!(network.total_bytes_sent, 500_000);
    assert_eq!(network.connections_listen, 2);
    assert_eq!(network.connections_established, 3);
    assert_eq!(network.connections_total, 9);
    Ok(())
}

#[test]
fn windows_is_named_as_the_earlier_agent_named_it() -> TestResult {
    let report = second_report()?;
    assert_eq!(report.hostname, "production-database-eu-01");
    let host = report
        .basic_infrastructure_metrics
        .host_metrics
        .ok_or("no host")?;
    assert_eq!(host.os, "windows");
    assert_eq!(host.platform, "Microsoft Windows Server 2022 Datacenter");
    assert_eq!(host.platform_version, "21H2");
    assert_eq!(host.platform_family, "Server");
    assert_eq!(host.kernel_version, "10.0.20348.2700 Build 20348.2700");
    assert_eq!(host.kernel_arch, std::env::consts::ARCH);
    assert_eq!(host.host_id, "9f8c7b6a-5d4e-4321-89ab-cdef01234567");
    assert_eq!(host.uptime_seconds, 86_430);
    assert_eq!(host.boot_time, 1_798_200_000 - 86_430);
    assert_eq!(host.num_processes, 4);

    for (product_name, build, product_type, platform, family) in [
        (
            "Windows 10 Pro",
            26100,
            "WinNT",
            "Microsoft Windows 11 Pro",
            "Standalone Workstation",
        ),
        (
            "Windows 10 Pro",
            19045,
            "WinNT",
            "Microsoft Windows 10 Pro",
            "Standalone Workstation",
        ),
        (
            "Windows Server 2019 Standard",
            17763,
            "LanmanNT",
            "Microsoft Windows Server 2019 Standard",
            "Server (Domain Controller)",
        ),
    ] {
        let answers = Answers {
            edition: Some(Edition {
                product_name: product_name.to_string(),
                version: [10, 0, build, 1],
                product_type: product_type.to_string(),
                ..Edition::default()
            }),
            ..Answers::default()
        };
        let report = report(&WindowsHost::default(), &answers, None, Instant::now());
        let host = report
            .basic_infrastructure_metrics
            .host_metrics
            .ok_or("no host")?;
        assert_eq!(
            [host.platform.as_str(), host.platform_family.as_str()],
            [platform, family]
        );
    }
    Ok(())
}

#[test]
fn windows_reports_each_process_with_its_user_start_and_command_line() -> TestResult {
    let report = second_report()?;
    let processes = report.processes.ok_or("no processes")?;
    let listed: Vec<_> = processes
        .iter()
        .map(|process| {
            (
                process.pid,
                process.name.as_str(),
                process.cpu_percent.round(),
            )
        })
        .collect();
    // The pid 0 stands for the time no process used.
    assert_eq!(
        listed,
        [
            (2210, "sqlservr.exe", 170.0),
            (4, "System", 10.0),
            (688, "csrss.exe", 0.0),
        ]
    );
    let database = &processes[0];
    assert_eq!(
        database.command,
        r#""C:\Program Files\SQL Server\Binn\sqlservr.exe" -sORDERS"#
    );
    assert_eq!(database.username, r"EXAMPLE\sql-orders");
    assert_eq!(database.create_time_ms, 1_798_100_002_210);
    assert_eq!(database.memory_bytes, 4 * GIB);
    assert_eq!(database.memory_percent, 25.0);
    assert_eq!(database.threads, 12);
    // Windows hides the command line and the user of a protected process, and tells the status of none.
    assert_eq!(processes[2].command, "");
    let sent = serde_json::to_value(&processes[2])?;
    assert_eq!(
        (sent.get("status"), sent.get("username")),
        (None, None),
        "{sent}"
    );
    Ok(())
}

#[test]
fn the_start_of_a_process_is_told_in_unix_time() {
    // 2009-02-13 23:31:30.123 UTC.
    assert_eq!(unix_ms(128_790_414_901_234_567), 1_234_567_890_123);
    // The first processes of a system can be without one.
    assert_eq!(unix_ms(0), 0);
}

#[test]
fn a_later_process_with_the_pid_of_an_earlier_one_does_not_take_over_its_time() -> TestResult {
    let host = WindowsHost::default();
    let start = Instant::now();
    let mut answers = database_server(0)?;
    answers.processes[3].cpu_seconds = 1.0;
    report(&host, &answers, None, start);
    let mut answers = database_server(30)?;
    answers.processes[3].started_ms += 20_000;
    let report = report(&host, &answers, None, start + Duration::from_secs(30));
    let processes = report.processes.ok_or("no processes")?;
    let later = processes.iter().find(|process| process.pid == 2210);
    assert_eq!(later.ok_or("not reported")?.cpu_percent, 0.0);
    Ok(())
}

#[test]
fn a_watched_windows_process_is_reported_beyond_the_top_ones() -> TestResult {
    let mut answers = database_server(0)?;
    answers.processes = (1..=205)
        .map(|pid| Process {
            pid,
            name: format!("svchost-{pid}.exe"),
            memory_bytes: 10 * GIB / u64::from(pid),
            ..Process::default()
        })
        .collect();
    let command = r"C:\Program Files\PostgreSQL\16\bin\postgres.exe -D C:\pgdata";
    answers.command_lines = rows(json!([{"ProcessId": 205, "CommandLine": command}]))?;
    let watched = normalize_watched_processes(&WatchedProcesses {
        commands: vec![command.to_string()],
        ..WatchedProcesses::default()
    });
    let report = report(
        &WindowsHost::default(),
        &answers,
        Some(&watched),
        Instant::now(),
    );
    let processes = report.processes.ok_or("no processes")?;
    assert_eq!(processes.len(), MAX_REPORTED_PROCESSES + 1);
    assert_eq!(processes.last().map(|process| process.pid), Some(205));
    assert_eq!(report.watched_processes, Some(watched));
    Ok(())
}

#[test]
fn a_usage_of_the_processors_that_could_not_be_read_is_left_out() -> TestResult {
    let host = WindowsHost::default();
    let start = Instant::now();
    let usage = |answers: &Answers, seconds: u64| {
        let report = report(&host, answers, None, start + Duration::from_secs(seconds));
        report.basic_infrastructure_metrics.cpu_metrics
    };
    // The first reading has none before it.
    assert_eq!(usage(&database_server(0)?, 0), None);
    assert_eq!(usage(&Answers::default(), 30), None);
    // Without Windows' performance counters, only what comes from them is missing.
    let broken = Answers {
        processors: Vec::new(),
        ..database_server(60)?
    };
    let cpu = usage(&broken, 60).ok_or("no usage of the processors")?;
    assert_eq!(cpu.percent_used.round(), 43.0);
    assert_eq!(cpu.cores, 3);
    assert_eq!(cpu.per_core_percent, Vec::<f64>::new());
    let shares = cpu.time_user_percent + cpu.time_system_percent + cpu.time_idle_percent;
    assert!((shares - 100.0).abs() < 1e-9, "{cpu:?}");
    Ok(())
}

#[test]
fn what_windows_does_not_tell_is_left_out_and_named_in_the_log() -> TestResult {
    let logs = LogCapture::start()?;
    let host = WindowsHost::default();
    for _ in 0..2 {
        let report = report(&host, &Answers::default(), None, Instant::now());
        let metrics = &report.basic_infrastructure_metrics;
        assert_eq!(metrics.cpu_metrics, None);
        assert_eq!(metrics.memory_metrics, None);
        assert_eq!(metrics.disk_metrics, None);
        assert_eq!(metrics.network_metrics, None);
        assert_eq!(metrics.load_metrics, None);
        assert_eq!(report.processes, None);
        let kernel_version = metrics
            .host_metrics
            .as_ref()
            .map(|host| host.kernel_version.as_str());
        assert_eq!(kernel_version, Some(""));
    }
    let text = logs.text()?;
    for part in [
        "the usage of the processors",
        "the memory",
        "the disks",
        "the network",
        "the load",
    ] {
        let line = format!("what=\"{part}\" reason=the report is sent without it");
        assert_eq!(text.matches(&line).count(), 1, "{line}: {text}");
    }
    Ok(())
}

#[test]
fn the_load_averages_follow_the_queue_of_the_processors() {
    let mut load = LoadMetrics::default();
    for _ in 0..12 {
        load = next_load(&load, 8.0, 5.0);
    }
    // After one minute of eight waiting, 63 % of them are in the average of one minute.
    assert!((load.load1 - 5.057).abs() < 0.001, "{load:?}");
    assert!((load.load5 - 1.450).abs() < 0.001, "{load:?}");
    assert!((load.load15 - 0.516).abs() < 0.001, "{load:?}");
    for _ in 0..720 {
        load = next_load(&load, 8.0, 5.0);
    }
    assert!((load.load1 - 8.0).abs() < 1e-9, "{load:?}");
    assert!(load.load15 > 7.8 && load.load15 < 8.0, "{load:?}");
}

#[test]
fn a_question_whose_thread_fails_is_asked_again() {
    static ASKED: AtomicUsize = AtomicUsize::new(0);
    let questions = Questions::default();
    let ask = || {
        let limit = Duration::from_secs(5);
        let paths = ["C:".to_string(), "D:".to_string()];
        questions.ask_paths(limit, paths, |path| {
            if path == "D:" && ASKED.fetch_add(1, Ordering::SeqCst) == 0 {
                std::panic::resume_unwind(Box::new(()));
            }
            Ok(path.to_lowercase())
        })
    };
    let answer = |path: &str| (path.to_string(), path.to_lowercase());
    let (answers, problem) = ask();
    assert_eq!(answers, [answer("C:")]);
    assert_eq!(
        problem.as_deref(),
        Some("D:: no answer; is its server gone?")
    );
    assert_eq!(ask(), (vec![answer("C:"), answer("D:")], None));
}
