//! What the probe reads over SSH of machines whose programs answer as these tests write down: a
//! FreeBSD and an OpenBSD server, and hosts that cannot tell everything. The probe's own script
//! runs on them.

use super::machines_tests::{left_out, metrics_of, TestResult, NOW_MS};
use super::otlp::HostMetricsSnapshot;
use super::ssh::{
    build_ssh_read_only_command, collect_ssh_host, parse_ssh_probe_output, test_ssh_host,
    ParsedSshHostTelemetry, SshCommandExecutor, SshExecResult, SshHostCache,
};
use super::types::{
    HostCollectionCredentials, HostCollectionErrorCode, HostCollectionJob, HostCollectionOptions,
    HostCollectionProtocol, HostCollectionReport, HostConnectionTestJob, HostConnectionTestReport,
    HostCredentialAuthMethod,
};
use super::unread;
use async_trait::async_trait;
use chrono::Utc;
use std::collections::BTreeMap;
use std::process::Command;

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// The programs the probe's script runs, beside `head`: none is looked for on the machine that runs
/// these tests.
const PROGRAMS: [&str; 19] = [
    "cat",
    "date",
    "df",
    "grep",
    "hostname",
    "id",
    "ifconfig",
    "iostat",
    "mount",
    "netstat",
    "nproc",
    "ps",
    "swapctl",
    "swapinfo",
    "sysctl",
    "systat",
    "systemctl",
    "uname",
    "vmstat",
];

/// A machine with a shell: each command it knows, with its words, and what that prints. The same
/// program with other words fails without a word, and so does one that is not told to answer in
/// English.
#[derive(Debug, Clone, Copy)]
struct Machine {
    answers: &'static [(&'static str, &'static str)],
}

impl Machine {
    /// The machine's programs, as functions, which a shell finds before any program.
    fn programs(&self) -> String {
        let mut programs: BTreeMap<&str, String> = PROGRAMS
            .into_iter()
            .map(|program| (program, String::new()))
            .collect();
        for &(command, answer) in self.answers {
            let (program, words) = command.split_once(' ').unwrap_or((command, ""));
            programs.entry(program).or_default().push_str(&format!(
                "'{words}') /bin/cat <<'THE_ANSWER'\n{answer}\nTHE_ANSWER\n;;\n"
            ));
        }
        // At the end of a pipe: a file it is given is one of the machine's.
        let mut text = "head() { [ $# = 2 ] && /usr/bin/head \"$@\"; }\n".to_string();
        for (program, answers) in programs {
            text.push_str(&format!(
                "{program}() {{\n[ \"$(/bin/sh -c 'echo $LC_MESSAGES$LC_NUMERIC')\" = CC ] || return 1\ncase \"$*\" in\n{answers}*) return 1 ;;\nesac\n}}\n"
            ));
        }
        text
    }

    /// What the machine says when the probe's command is run on it.
    fn say(&self, command: &str) -> TestResult<String> {
        let script = command
            .strip_prefix("sh -c '")
            .and_then(|rest| rest.strip_suffix('\''))
            .ok_or("the command is no script for sh")?;
        // Each of these ends or changes the script in one of the shells a login may have.
        assert!(!script.contains(['\'', '\n', '\\', '!']), "{script}");
        let ran = Command::new("/bin/sh")
            .env("PATH", "/no-programs")
            .env("LANG", "de_DE.UTF-8")
            .arg("-c")
            .arg(format!("{}{script}", self.programs()))
            .output()?;
        Ok(String::from_utf8(ran.stdout)?)
    }

    fn read(&self, options: &HostCollectionOptions) -> TestResult<ParsedSshHostTelemetry> {
        let said = self.say(&build_ssh_read_only_command(options))?;
        Ok(parse_ssh_probe_output(
            &said,
            "10.0.1.10",
            NOW_MS,
            None,
            None,
            options,
        ))
    }

    /// What a probe reports that collects it.
    async fn collect(&self, options: HostCollectionOptions) -> HostCollectionReport {
        let test = ssh_test_job();
        let job = HostCollectionJob {
            host_id: "host-1".to_string(),
            host_identifier: "10.0.1.10".to_string(),
            host_name: "10.0.1.10".to_string(),
            raw_protocol: test.raw_protocol,
            protocol: test.protocol,
            address: test.address,
            port: test.port,
            use_tls: test.use_tls,
            credentials: test.credentials,
            trusted_identity_fingerprint: None,
            collection_interval_in_minutes: 1,
            options,
            settings_version: 1,
        };
        collect_ssh_host(&job, &SshHostCache::default(), &Utc::now, self).await
    }

    /// What a probe reports of its connection test.
    async fn test(&self) -> HostConnectionTestReport {
        test_ssh_host(&ssh_test_job(), &Utc::now, self).await
    }
}

#[async_trait]
impl SshCommandExecutor for Machine {
    async fn execute(
        &self,
        _address: &str,
        _port: u16,
        _credentials: &HostCollectionCredentials,
        _trusted_identity_fingerprint: Option<&str>,
        command: &str,
    ) -> SshExecResult {
        let said = self.say(command);
        SshExecResult {
            succeeded: said.is_ok(),
            error_message: said.as_ref().err().map(ToString::to_string),
            stdout: said.ok(),
            error_code: None,
            presented_identity: None,
        }
    }
}

fn ssh_test_job() -> HostConnectionTestJob {
    HostConnectionTestJob {
        host_connection_test_id: "test-1".to_string(),
        raw_protocol: "SSH".to_string(),
        protocol: Some(HostCollectionProtocol::Ssh),
        address: "10.0.1.10".to_string(),
        port: 22,
        use_tls: false,
        credentials: HostCollectionCredentials {
            protocol: HostCollectionProtocol::Ssh,
            auth_method: HostCredentialAuthMethod::SshPassword,
            username: Some("oneuptime".to_string()),
            password: Some("secret".to_string()),
            ssh_private_key: None,
            ssh_passphrase: None,
            win_rm_domain: None,
            snmp_community: None,
            snmp_v3_security_level: None,
            snmp_v3_auth_protocol: None,
            snmp_v3_auth_key: None,
            snmp_v3_priv_protocol: None,
            snmp_v3_priv_key: None,
        },
        trusted_identity_fingerprint: None,
    }
}

/// A file server on FreeBSD, with its system on ZFS and its data on UFS.
const FREEBSD: Machine = Machine {
    answers: &[
        ("uname -s", "FreeBSD"),
        ("uname -m", "amd64"),
        ("uname -r", "14.1-RELEASE-p5"),
        ("uname -n", "files-01.example.com"),
        (
            "cat /etc/os-release",
            "NAME=FreeBSD\nVERSION=\"14.1-RELEASE-p5\"\nVERSION_ID=\"14.1\"\nID=freebsd\nPRETTY_NAME=\"FreeBSD 14.1-RELEASE-p5\"",
        ),
        (
            "sysctl hw.ncpu hw.physmem kern.cp_time kern.boottime vm.loadavg vfs.bufspace \
             vm.stats.vm.v_page_size vm.stats.vm.v_free_count vm.stats.vm.v_inactive_count \
             vm.stats.vm.v_cache_count kstat.zfs.misc.arcstats.size security.bsd.see_other_uids",
            "\
hw.ncpu: 4
hw.physmem: 17179869184
kern.cp_time: 500000 12000 256000 32000 3200000
kern.boottime: { sec = 1799136000, usec = 271828 } Tue Jan  5 08:00:00 2027
vm.loadavg: { 0.52 0.48 0.41 }
vfs.bufspace: 268435456
vm.stats.vm.v_page_size: 4096
vm.stats.vm.v_free_count: 524288
vm.stats.vm.v_inactive_count: 1048576
vm.stats.vm.v_cache_count: 0
kstat.zfs.misc.arcstats.size: 4294967296
security.bsd.see_other_uids: 1",
        ),
        ("date +%s", "1799222400"),
        ("id -u", "1001"),
        (
            "swapinfo -k",
            "\
Device          1K-blocks     Used    Avail Capacity
/dev/ada0p3       2097152   524288  1572864    25%
/dev/ada1p3       2097152   524288  1572864    25%
Total             4194304  1048576  3145728    25%",
        ),
        (
            "df -kTi",
            "\
Filesystem         Type    1K-blocks     Used     Avail Capacity  iused     ifree %iused  Mounted on
zroot/ROOT/default zfs     471859200  5242880 466616320     1%   135168 933232640    0%   /
devfs              devfs           1        0         1     0%        0         0     -   /dev
procfs             procfs          8        0         8     0%        1      3000    0%   /proc
/dev/ada2p1        ufs      52428800 26214400  22020096    54%    65536   6488064    1%   /srv/backup files",
        ),
        (
            "netstat -ibnW",
            "\
Name    Mtu Network       Address              Ipkts Ierrs Idrop     Ibytes    Opkts Oerrs     Obytes  Coll
em0    1500 <Link#1>      00:00:5e:00:53:01  1234567     0     0 5368709120   987654     0 2147483648     0
em0       - 192.0.2.0/24  192.0.2.10         1230000     -     - 5300000000   980000     - 2100000000     -
em1*   1500 <Link#2>      00:00:5e:00:53:02        0     0     0          0        0     0          0     0
lo0   16384 <Link#3>      lo0                   4096     0     0     524288     4096     0     524288     0
lo0       - 127.0.0.0/8   127.0.0.1             4096     -     -     524288     4096     -     524288     -
tun0   1420 <Link#4>                            2048     0     0    1048576     1024     0     524288     0",
        ),
        (
            "iostat -Ix",
            "                        extended device statistics
device           r/i         w/i         kr/i         kw/i qlen   tsvc_t/i      sb/i
ada0        204800.0    409600.0    8388608.0   16777216.5    0     1024.5     512.2
cd0              0.0         0.0          0.0          0.0    0        0.0       0.0
pass0           12.0         0.0          0.4          0.0    0        0.0       0.0 ",
        ),
        (
            "ifconfig -a",
            "\
em0: flags=1008843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST,LOWER_UP> metric 0 mtu 1500
\tether 00:00:5e:00:53:01
\tinet 192.0.2.10 netmask 0xffffff00 broadcast 192.0.2.255
\tinet6 fe80::200:5eff:fe00:5301%em0 prefixlen 64 scopeid 0x1
\tinet6 2001:db8::10 prefixlen 64
lo0: flags=1008049<UP,LOOPBACK,RUNNING,MULTICAST,LOWER_UP> metric 0 mtu 16384
\tinet6 ::1 prefixlen 128
\tinet 127.0.0.1 netmask 0xff000000",
        ),
        ("ps -axo stat=", "DLs\nWL\nILs\nRNL\nSs\nI\nR+\nL\nZ"),
        (
            "ps -axwwr -o pid= -o user= -o pcpu= -o rss= -o comm= -o args=",
            "\
   11 root     380.0     64 idle             [idle]
 1402 postgres  40.0 524288 postgres         postgres: checkpointer
 1733 www        8.0  65536 nginx            nginx: worker process",
        ),
    ],
};

/// A gateway on OpenBSD.
const OPENBSD: Machine = Machine {
    answers: &[
        ("uname -s", "OpenBSD"),
        ("uname -m", "amd64"),
        ("uname -r", "7.6"),
        ("uname -n", "gw-01.example.com"),
        (
            "sysctl hw.ncpuonline hw.physmem kern.cp_time vm.loadavg",
            "\
hw.ncpuonline=2
hw.physmem=8589934592
kern.cp_time=300000,0,100000,20000,80000,1500000
vm.loadavg=0.15 0.10 0.08",
        ),
        ("sysctl -n kern.boottime", "1799049600"),
        ("date +%s", "1799222400"),
        (
            "vmstat -s",
            "       4096 bytes per page
    2060000 pages managed
     524288 pages free
     400000 pages active
     262144 pages inactive
          0 pages being paged out
         12 pages wired",
        ),
        (
            "systat -a -b -s 1 -w 120 iostat",
            "

    1 users Load 0.15 0.10 0.08                        gw-01.example.com 12:00:00

DEVICE               READ    WRITE     RTPS     WTPS      SEC                     STATS
sd0              52428800 2097152K    12345   234567     12.3
cd0                     0        0        0        0      0.0
                                                                           262144 total pages
                                                                               12 dirty pages    ",
        ),
        (
            "swapctl -lk",
            "\
Device      1K-blocks     Used    Avail Capacity  Priority
/dev/sd0b     2097152   524288  1572864    25%    0",
        ),
        (
            "df -ki",
            "\
Filesystem  1K-blocks      Used     Avail Capacity  iused    ifree %iused  Mounted on
/dev/sd0a     1048576    262144    734003    27%    2048   153600     2%   /
/dev/sd0k   209715200 104857600  94371840    53%   20480 27000000     1%   /home
mfs:32145     1048576      1024    995123     1%       8   131072     1%   /tmp",
        ),
        (
            "mount",
            "\
/dev/sd0a on / type ffs (local)
/dev/sd0k on /home type ffs (local, nodev, nosuid)
mfs:32145 on /tmp type mfs (asynchronous, local, nodev, nosuid, size=2097152 512-blocks)",
        ),
        (
            "netstat -ibn",
            "\
Name    Mtu   Network     Address              Ibytes     Obytes
lo0     32768 <Link>                           524288     524288
lo0     32768 127/8       127.0.0.1            524288     524288
em0     1500  <Link>      00:00:5e:00:53:03 8589934592 4294967296
em0     1500  198.51.100/ 198.51.100.7      8589934592 4294967296
em1*    1500  <Link>      00:00:5e:00:53:04          0          0
pflog0  33136 <Link>                                 0      65536",
        ),
        (
            "ifconfig -a",
            "\
lo0: flags=2008049<UP,LOOPBACK,RUNNING,MULTICAST,LRO> mtu 32768
\tinet6 ::1 prefixlen 128
\tinet 127.0.0.1 netmask 0xff000000
em0: flags=8843<UP,BROADCAST,RUNNING,SIMPLEX,MULTICAST> mtu 1500
\tlladdr 00:00:5e:00:53:03
\tinet 198.51.100.7 netmask 0xffffff00 broadcast 198.51.100.255",
        ),
        ("ps -axo stat=", "I+pU\nSsp\nR+/1\nZ"),
        (
            "ps -axwwr -o pid= -o user= -o pcpu= -o rss= -o comm= -o args=",
            "48213 _nginx   12.5  20480 nginx                   nginx: worker process (nginx)",
        ),
    ],
};

/// The metrics that a collection of any server brings, whatever its system.
const METRICS: [&str; 14] = [
    "system.cpu.logical.count",
    "system.cpu.utilization",
    "system.memory.usage",
    "system.memory.utilization",
    "system.paging.usage",
    "system.cpu.load_average.1m",
    "system.uptime",
    "system.filesystem.usage",
    "system.filesystem.inodes.usage",
    "system.network.io",
    "system.disk.io",
    "system.processes.count",
    "process.cpu.utilization",
    "process.memory.usage",
];

fn with_top_processes(count: usize) -> HostCollectionOptions {
    HostCollectionOptions {
        collect_processes: Some(true),
        max_processes: Some(count),
        ..HostCollectionOptions::default()
    }
}

/// Memory by its state, in GiB, in the order used, free, inactive, cached and buffered.
fn memory_of(snapshot: &HostMetricsSnapshot) -> Option<[Option<f64>; 5]> {
    let memory = snapshot.memory.as_ref()?;
    let states = [
        Some(memory.used_bytes),
        Some(memory.free_bytes),
        memory.inactive_bytes,
        memory.cached_bytes,
        memory.buffered_bytes,
    ];
    Some(states.map(|bytes| bytes.map(|bytes| bytes / GIB)))
}

/// Where a file system is, of what kind, its size and free space in GiB, and its inodes in use.
type FileSystem<'a> = (&'a str, Option<&'a str>, f64, f64, Option<f64>);

fn filesystems_of(snapshot: &HostMetricsSnapshot) -> Vec<FileSystem<'_>> {
    snapshot
        .filesystems
        .iter()
        .map(|fs| {
            (
                fs.mountpoint.as_str(),
                fs.fs_type.as_deref(),
                fs.total_bytes / GIB,
                fs.free_bytes / GIB,
                fs.inodes_used,
            )
        })
        .collect()
}

/// Each interface and each disk, with its two counters.
fn counters_of(snapshot: &HostMetricsSnapshot) -> Vec<(&str, f64, f64)> {
    let interfaces = snapshot
        .network_interfaces
        .iter()
        .map(|one| (one.device.as_str(), one.receive_bytes, one.transmit_bytes));
    let disks = snapshot
        .disks
        .iter()
        .map(|one| (one.device.as_str(), one.read_bytes, one.write_bytes));
    interfaces.chain(disks).collect()
}

/// A host is added under the name that a collector on it would send, so that it stays one host
/// when a collector takes over: what the machine calls itself, not its full name.
#[test]
fn a_test_over_ssh_names_the_host_as_its_collector_would() -> TestResult {
    let machine = Machine {
        answers: &[
            ("uname -n", "web-prod-01"),
            ("hostname -f", "web-prod-01.example.com"),
            ("hostname", "web-prod-01"),
        ],
    };
    let read = machine.read(&HostCollectionOptions::default())?;
    assert_eq!(read.summary.hostname.as_deref(), Some("web-prod-01"));
    Ok(())
}

/// A FreeBSD server gives what a Linux server gives, read with the commands it has.
#[test]
fn a_freebsd_server_is_read_to_its_end() -> TestResult {
    let read = FREEBSD.read(&with_top_processes(1))?;
    let host = &read.snapshot;

    assert_eq!(host.os_type.as_deref(), Some("freebsd"));
    assert_eq!(
        host.os_description.as_deref(),
        Some("FreeBSD 14.1-RELEASE-p5")
    );
    assert_eq!(host.ip_addresses, ["192.0.2.10", "2001:db8::10"]);
    assert_eq!(read.summary.cpu_cores, Some(4));
    assert_eq!(read.summary.cpu_percent, Some(20.0));
    let cpu = host.cpu_utilization.as_ref().ok_or("no CPU")?;
    assert_eq!((cpu.wait, cpu.steal), (None, None));
    assert_eq!(
        memory_of(host),
        Some([Some(5.75), Some(2.0), Some(4.0), Some(4.0), Some(0.25)])
    );
    let swap = host.swap.as_ref().ok_or("no swap")?;
    assert_eq!((swap.used_bytes / GIB, swap.free_bytes / GIB), (1.0, 3.0));
    let load = host.load_average.as_ref().ok_or("no load")?;
    assert_eq!((load.m1, load.m5, load.m15), (0.52, Some(0.48), Some(0.41)));
    assert_eq!(host.uptime_seconds, Some(86_400.0));
    assert_eq!(
        filesystems_of(host),
        [
            ("/", Some("zfs"), 450.0, 445.0, Some(135_168.0)),
            ("/srv/backup files", Some("ufs"), 50.0, 21.0, Some(65_536.0)),
        ]
    );
    assert_eq!(
        counters_of(host),
        [
            ("em0", 5_368_709_120.0, 2_147_483_648.0),
            ("em1", 0.0, 0.0),
            ("tun0", 1_048_576.0, 524_288.0),
            ("ada0", 8_589_934_592.0, 17_179_869_696.0),
        ]
    );
    let counts: Vec<(&str, u64)> = host
        .process_counts_by_status
        .iter()
        .map(|(status, count)| (status.as_str(), *count))
        .collect();
    assert_eq!(
        counts,
        [
            ("blocked", 1),
            ("idle", 3),
            ("locked", 1),
            ("running", 2),
            ("sleeping", 1),
            ("zombie", 1),
        ]
    );
    // The time no process used is listed as one, and is none.
    let [process] = host.processes.as_slice() else {
        return Err(format!("{:?}", host.processes).into());
    };
    assert_eq!(process.executable_name, "postgres");
    assert_eq!(process.cpu_utilization, Some(0.1));
    Ok(())
}

/// OpenBSD says the same with other commands, and in other columns.
#[test]
fn an_openbsd_server_is_read_to_its_end() -> TestResult {
    let read = OPENBSD.read(&with_top_processes(25))?;
    let host = &read.snapshot;

    assert_eq!(host.os_type.as_deref(), Some("openbsd"));
    assert_eq!(host.os_description.as_deref(), Some("OpenBSD 7.6"));
    assert_eq!(host.ip_addresses, ["198.51.100.7"]);
    assert_eq!(read.summary.cpu_cores, Some(2));
    assert_eq!(read.summary.cpu_percent, Some(25.0));
    assert_eq!(
        memory_of(host),
        Some([Some(4.0), Some(2.0), Some(1.0), Some(1.0), None])
    );
    let swap = host.swap.as_ref().ok_or("no swap")?;
    assert_eq!((swap.used_bytes / GIB, swap.free_bytes / GIB), (0.5, 1.5));
    let load = host.load_average.as_ref().ok_or("no load")?;
    assert_eq!((load.m1, load.m5, load.m15), (0.15, Some(0.10), Some(0.08)));
    assert_eq!(host.uptime_seconds, Some(172_800.0));
    assert_eq!(
        filesystems_of(host),
        [
            (
                "/",
                Some("ffs"),
                1.0,
                734_003.0 * 1024.0 / GIB,
                Some(2_048.0)
            ),
            ("/home", Some("ffs"), 200.0, 90.0, Some(20_480.0)),
        ]
    );
    assert_eq!(
        counters_of(host),
        [
            ("em0", 8_589_934_592.0, 4_294_967_296.0),
            ("em1", 0.0, 0.0),
            ("sd0", 52_428_800.0, 2_147_483_648.0),
        ]
    );
    let statuses: Vec<&str> = host
        .process_counts_by_status
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(statuses, ["idle", "running", "sleeping", "zombie"]);
    let [process] = host.processes.as_slice() else {
        return Err(format!("{:?}", host.processes).into());
    };
    assert_eq!(process.executable_name, "nginx");
    assert_eq!(process.cpu_utilization, Some(0.0625));
    Ok(())
}

/// Both bring every metric a page or a monitor of a host asks for, and lack the services alone,
/// which the collection and the connection test both say.
#[tokio::test]
async fn a_bsd_server_lacks_its_services_alone_and_says_so() {
    for machine in [FREEBSD, OPENBSD] {
        let report = machine.collect(with_top_processes(5)).await;
        assert!(report.succeeded, "{report:?}");
        let metrics = metrics_of(&report);
        for metric in METRICS {
            assert!(metrics.contains(metric), "{metric}: {metrics:?}");
        }
        assert_eq!(left_out(report.summary.as_ref()), [unread::NO_SYSTEMD]);

        let without_services = HostCollectionOptions {
            collect_services: Some(false),
            ..HostCollectionOptions::default()
        };
        let report = machine.collect(without_services).await;
        assert!(left_out(report.summary.as_ref()).is_empty(), "{report:?}");

        let test = machine.test().await;
        assert!(test.succeeded, "{test:?}");
        assert_eq!(left_out(test.summary.as_ref()), [unread::NO_SYSTEMD]);
    }
}

/// What a host's answers leave out is said part by part, or at once where the probe does not know
/// the system.
#[tokio::test]
async fn what_the_answers_of_a_host_leave_out_is_said() {
    let container = Machine {
        answers: &[
            ("uname -s", "Linux"),
            ("nproc", "2"),
            ("head -n 1 /proc/stat", "cpu  100 0 50 850 0 0 0 0"),
            (
                "cat /proc/meminfo",
                "MemTotal: 2097152 kB\nMemFree: 1048576 kB",
            ),
            ("cat /proc/loadavg", "0.10 0.05 0.01 1/80 4242"),
            ("cat /proc/uptime", "3600.00 7000.00"),
            (
                "df -P -k",
                "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/vda1 41943040 20971520 20971520 50% /",
            ),
        ],
    };
    let no_answer = |part: &str| format!("{part}: {}", unread::NO_ANSWER);
    let (network, disks, processes) = (
        no_answer("Network traffic"),
        no_answer("Disk activity"),
        no_answer("Processes"),
    );
    let of_the_container = [
        network.as_str(),
        disks.as_str(),
        processes.as_str(),
        unread::NO_SYSTEMD,
    ];

    let netbsd = Machine {
        answers: &[
            ("uname -s", "NetBSD"),
            (
                "df -P -k",
                "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/wd0a 41943040 20971520 20971520 50% /",
            ),
        ],
    };
    let not_known = unread::unknown_system("NetBSD");
    let of_netbsd = [not_known.as_str()];

    for (machine, said) in [(container, &of_the_container[..]), (netbsd, &of_netbsd[..])] {
        let report = machine.collect(HostCollectionOptions::default()).await;
        assert!(report.succeeded, "{report:?}");
        assert_eq!(left_out(report.summary.as_ref()), said);
        let test = machine.test().await;
        assert!(test.succeeded, "{test:?}");
        assert_eq!(left_out(test.summary.as_ref()), said);
    }
}

/// A FreeBSD server may be set to show an account no processes of others. Root sees them all.
#[test]
fn a_count_of_the_accounts_own_processes_is_said_to_be_that() -> TestResult {
    let options = HostCollectionOptions::default();
    let hides_them = FREEBSD
        .say(&build_ssh_read_only_command(&options))?
        .replace("see_other_uids: 1", "see_other_uids: 0");
    let for_root = hides_them.replace("\n1001\n", "\n0\n");
    for (said, is_missing) in [(&hides_them, true), (&for_root, false)] {
        let read = parse_ssh_probe_output(said, "10.0.1.10", NOW_MS, None, None, &options);
        assert_eq!(
            left_out(Some(&read.summary)).contains(&unread::OWN_PROCESSES),
            is_missing
        );
    }
    Ok(())
}

/// A login that may run nothing is no host that can be collected: its connection test fails for
/// the same reason as a collection would.
#[tokio::test]
async fn a_host_that_answers_nothing_fails_its_connection_test() {
    let machine = Machine { answers: &[] };
    let test = machine.test().await;
    let report = machine.collect(HostCollectionOptions::default()).await;
    assert!(!test.succeeded && !report.succeeded, "{test:?} {report:?}");
    assert_eq!(
        test.error_code,
        Some(HostCollectionErrorCode::UnsupportedOs)
    );
    assert_eq!(test.error_code, report.error_code);
    assert_eq!(test.error_message, report.error_message);
}

/// The command as a login's shell gets it, on the machine these tests run on.
#[cfg(target_os = "linux")]
#[test]
fn the_command_reads_a_linux_host() -> TestResult {
    let options = HostCollectionOptions::default();
    let ran = Command::new("/bin/sh")
        .arg("-c")
        .arg(build_ssh_read_only_command(&options))
        .output()?;
    let said = String::from_utf8_lossy(&ran.stdout);
    let read = parse_ssh_probe_output(&said, "10.0.1.10", NOW_MS, None, None, &options);
    let host = &read.snapshot;
    assert_eq!(host.os_type.as_deref(), Some("linux"));
    assert!(
        host.cpu_utilization.is_some()
            && host.memory.is_some()
            && host.load_average.is_some()
            && host.uptime_seconds.is_some(),
        "{said}"
    );
    Ok(())
}
