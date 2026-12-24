//! Packet capture, run against stand-ins: a fake tcpdump - a shell script that writes a real
//! pcap stream to standard output and answers SIGINT as tcpdump does - and a fake OneUptime
//! (axum on 127.0.0.1) that hands out captures and records what the probe uploads. Ported from
//! Node's `Tests/Utils/PacketCapture/PacketCaptureRunner.test.ts`,
//! `Tests/Jobs/PacketCapture/FetchPacketCaptures.test.ts` and
//! `Tests/Jobs/PacketCapture/ReportCapability.test.ts`.

use super::job::{
    capability_json, to_report, CaptureRunner, PacketCaptureList, PacketCaptures,
    PACKET_CAPTURE_PROBE_CONCURRENCY, UPLOAD_TIMEOUT,
};
use super::limits::{PacketCaptureLimits, HARD_MAX_PACKET_CAPTURE_LIMITS};
use super::pcap;
use super::runner::{
    build_tcpdump_arguments, describe_capture_tool_failure,
    describe_capture_tool_failure_for_privileges, describe_spawn_error, detect_capture_tool,
    hold_job_to_limits, parse_proc_status_privileges, run_packet_capture, summarize_tool_output,
    CaptureCommand, CaptureToolInfo, HeldPacketCaptureJob, PacketCaptureEndReason,
    PacketCaptureRunResult, ProcessPrivilegeInfo, RunPacketCaptureOptions, TCPDUMP_SNAP_LENGTH,
};
use super::settings::{read_packet_capture_settings, PacketCaptureSettings};
use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::interface_addresses::CaptureInterfaceInfo;
use crate::pending_work::ProbePendingWorkGate;
use crate::server_busy::ServerBusyTracker;
use crate::test_support::{capture_logs, decode_json_body, serve, wait_until, write_script};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use base64::Engine as _;
use ou_config::EnvSource;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A stand-in for tcpdump (Node's `TestingUtils/FakeTcpdump.cjs`), run as
/// `tcpdump <mode>[@<file>] <tcpdump's arguments...>`. It writes a pcap file to standard output
/// the way `tcpdump -w - -U` does - the global header, then each packet as it is "captured" -
/// and its messages to standard error in tcpdump's words:
///
/// - `stream`: a 60-byte packet every 20 ms, the first after 20 ms, until SIGINT; then
///   "N packets captured";
/// - `count`: exactly the `-c` packets, then exits 0 (the packet limit);
/// - `burst`: 1500-byte packets as fast as it can until SIGINT;
/// - `die`: 3 packets, then stops with an error of its own;
/// - `ignoresigint`: packets until SIGKILL, SIGINT ignored; it writes its process id to
///   `<script>.pid`;
/// - `permission`, `nodevice`, `badfilter`: refuses as tcpdump does;
/// - `silentfail`: exits 1 with nothing to say;
/// - `version`, `noversion`, `novline`: answers `--version` as tcpdump 4.99.3 does, with
///   nothing and exit 1, or with something else and exit 0.
///
/// Every run appends its mode to `<script>.starts`; a mode written `count@<file>` first writes
/// the arguments it was started with to that file, one a line.
const FAKE_TCPDUMP: &str = r#"mode=${1%%@*}
case $1 in *@*) args_file=${1#*@} ;; *) args_file= ;; esac
shift
echo "$mode" >> "$0.starts"
if [ -n "$args_file" ]; then
  : > "$args_file"
  for arg in "$@"; do printf '%s\n' "$arg" >> "$args_file"; done
fi
iface=any
count=1
previous=
for arg in "$@"; do
  case $previous in
    -i) iface=$arg ;;
    -c) count=$arg ;;
  esac
  previous=$arg
done
packets=0
header() {
  if [ "$iface" = any ]; then link='\161'; else link='\001'; fi
  printf '\324\303\262\241\002\000\004\000\000\000\000\000\000\000\000\000\000\000\004\000'"$link"'\000\000\000'
}
packet60() {
  printf '\000\000\000\150\000\000\000\000\074\000\000\000\074\000\000\000%60s' ''
  packets=$((packets + 1))
}
packet1500() {
  printf '\000\000\000\150\000\000\000\000\334\005\000\000\334\005\000\000%1500s' ''
  packets=$((packets + 1))
}
listening() {
  printf 'tcpdump: listening on %s, link-type EN10MB (Ethernet), snapshot length 262144 bytes\n' "$iface" >&2
}
finish() {
  printf '%s packets captured\n%s packets received by filter\n0 packets dropped by kernel\n' "$packets" "$packets" >&2
  exit "$1"
}
case $mode in
  version) printf 'tcpdump version 4.99.3\nlibpcap version 1.10.3\n'; exit 0 ;;
  noversion) exit 1 ;;
  novline) printf 'usage: tcpdump [-AbdDefhHIJKlLnNOpqStuUvxX#]\n'; exit 0 ;;
  permission)
    printf "tcpdump: %s: You don't have permission to perform this capture on that device\n(socket: Operation not permitted)\n" "$iface" >&2
    exit 1 ;;
  nodevice)
    printf 'tcpdump: %s: No such device exists\n(No such device exists)\n' "$iface" >&2
    exit 1 ;;
  badfilter)
    printf 'tcpdump: syntax error in filter expression: syntax error\n' >&2
    exit 1 ;;
  silentfail) exit 1 ;;
  count)
    listening
    header
    i=0
    while [ "$i" -lt "$count" ]; do packet60; i=$((i + 1)); done
    finish 0 ;;
  die)
    listening
    header
    packet60
    packet60
    packet60
    printf 'tcpdump: pcap_loop: The interface disappeared\n' >&2
    finish 1 ;;
  stream)
    trap 'finish 0' INT
    listening
    header
    while :; do sleep 0.02; packet60; done ;;
  burst)
    trap 'finish 0' INT
    listening
    header
    while :; do packet1500; done ;;
  ignoresigint)
    trap '' INT
    echo $$ > "$0.pid"
    listening
    header
    while :; do packet60; sleep 0.02; done ;;
  *)
    printf 'fake tcpdump: unknown mode "%s"\n' "$mode" >&2
    exit 1 ;;
esac"#;

/// The fake tcpdump, in a directory of its own that goes with it.
struct FakeTcpdump {
    dir: tempfile::TempDir,
    path: PathBuf,
}

impl FakeTcpdump {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let path = write_script(dir.path(), "tcpdump", FAKE_TCPDUMP)?;
        Ok(Self { dir, path })
    }

    fn command(&self, mode: &str) -> CaptureCommand {
        CaptureCommand {
            path: self.path.to_string_lossy().into_owned(),
            prefix_args: vec![mode.to_string()],
        }
    }

    /// Where a `<mode>@<file>` run writes its arguments.
    fn args_file(&self) -> PathBuf {
        self.dir.path().join("args")
    }

    fn lines_of(path: &std::path::Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .map(|text| text.lines().map(ToString::to_string).collect())
            .unwrap_or_default()
    }

    /// The arguments the last `<mode>@<file>` run was started with.
    fn args(&self) -> Vec<String> {
        Self::lines_of(&self.args_file())
    }

    /// The mode of every run so far.
    fn starts(&self) -> Vec<String> {
        Self::lines_of(&PathBuf::from(format!("{}.starts", self.path.display())))
    }
}

/// A capture as the server hands it out, with `overrides` (`job()` in Node's tests).
fn job(overrides: Value) -> Value {
    let mut job = json!({
        "id": "33333333-3333-4333-8333-333333333333",
        "interfaceName": "eth0",
        "bpfFilter": "host 10.0.0.5",
        "maxDurationInSeconds": 60,
        "maxPackets": 100,
        "maxFileSizeInBytes": 1024 * 1024,
    });
    if let (Some(fields), Some(overrides)) = (job.as_object_mut(), overrides.as_object()) {
        for (key, value) in overrides {
            fields.insert(key.clone(), value.clone());
        }
    }
    job
}

/// Runs `job` with `command`, held to the hard maximums.
async fn run_with(
    command: CaptureCommand,
    job: Value,
    stop: CancellationToken,
    stop_grace: Duration,
) -> PacketCaptureRunResult {
    run_packet_capture(RunPacketCaptureOptions {
        job,
        limits: HARD_MAX_PACKET_CAPTURE_LIMITS,
        stop,
        command,
        stop_grace,
    })
    .await
}

/// Runs `job` with the fake tcpdump in `mode`.
async fn run(fake: &FakeTcpdump, mode: &str, overrides: Value) -> PacketCaptureRunResult {
    run_with(
        fake.command(mode),
        job(overrides),
        CancellationToken::new(),
        Duration::from_secs(2),
    )
    .await
}

fn held(overrides: Value, limits: &PacketCaptureLimits) -> HeldPacketCaptureJob {
    hold_job_to_limits(&job(overrides), limits)
}

// ---------------------------------------------------------------------------------------------
// holdJobToLimits
// ---------------------------------------------------------------------------------------------

#[test]
fn a_job_inside_the_probe_s_limits_runs_as_it_was_handed() {
    assert_eq!(
        held(
            json!({ "bpfFilter": "  port   53 " }),
            &HARD_MAX_PACKET_CAPTURE_LIMITS
        ),
        HeldPacketCaptureJob {
            interface_name: "eth0".to_string(),
            interface_name_is_text: true,
            bpf_filter: Some("port 53".to_string()),
            max_duration_in_seconds: 60,
            max_packets: 100,
            max_file_size_in_bytes: 1024 * 1024,
        }
    );
}

#[test]
fn whatever_the_server_sent_the_probe_s_own_lower_maximums_win() {
    let job = held(
        json!({
            "maxDurationInSeconds": 1800,
            "maxPackets": 1_000_000,
            "maxFileSizeInBytes": 25 * 1024 * 1024,
        }),
        &PacketCaptureLimits {
            max_duration_in_seconds: 300,
            max_packets: 1_000_000,
            max_file_size_in_mb: 5,
        },
    );
    assert_eq!(job.max_duration_in_seconds, 300);
    assert_eq!(job.max_packets, 1_000_000);
    assert_eq!(job.max_file_size_in_bytes, 5 * 1024 * 1024);
}

#[test]
fn and_the_hard_maximums_hold_even_when_the_probe_s_settings_say_more() {
    let job = held(
        json!({
            "maxDurationInSeconds": 86_400,
            "maxPackets": 99_999_999,
            "maxFileSizeInBytes": 1024 * 1024 * 1024,
        }),
        &PacketCaptureLimits {
            max_duration_in_seconds: 99_999,
            max_packets: 99_999_999,
            max_file_size_in_mb: 999,
        },
    );
    assert_eq!(job.max_duration_in_seconds, 1800);
    assert_eq!(job.max_packets, 1_000_000);
    assert_eq!(job.max_file_size_in_bytes, 25 * 1024 * 1024);
}

#[test]
fn a_limit_below_its_minimum_or_not_a_number_is_held_to_something_safe() {
    let job = held(
        json!({
            "maxDurationInSeconds": 1,
            "maxPackets": 0,
            "maxFileSizeInBytes": "not a number",
        }),
        &HARD_MAX_PACKET_CAPTURE_LIMITS,
    );
    assert_eq!(job.max_duration_in_seconds, 5);
    assert_eq!(job.max_packets, 1);
    assert_eq!(job.max_file_size_in_bytes, 25 * 1024 * 1024);

    // A limit the server left out is the probe's maximum, as Node's `Number(undefined)` read it.
    let job = hold_job_to_limits(
        &json!({ "id": "a", "interfaceName": "eth0" }),
        &HARD_MAX_PACKET_CAPTURE_LIMITS,
    );
    assert_eq!(job.max_duration_in_seconds, 1800);
    assert_eq!(job.max_packets, 1_000_000);
    assert_eq!(job.max_file_size_in_bytes, 25 * 1024 * 1024);
    assert_eq!(job.bpf_filter.as_deref(), Some(""));
}

// ---------------------------------------------------------------------------------------------
// buildTcpdumpArguments
// ---------------------------------------------------------------------------------------------

fn arguments(overrides: Value) -> Result<Vec<String>, String> {
    build_tcpdump_arguments(&held(overrides, &HARD_MAX_PACKET_CAPTURE_LIMITS))
}

#[test]
fn the_interface_no_name_lookups_packet_by_packet_to_standard_output_the_filter_as_one_argument() {
    assert_eq!(
        arguments(json!({ "bpfFilter": "host 10.0.0.5 and (tcp port 443 or udp port 53)" })),
        Ok(vec![
            "-i".to_string(),
            "eth0".to_string(),
            "-n".to_string(),
            "-U".to_string(),
            "-s".to_string(),
            TCPDUMP_SNAP_LENGTH.to_string(),
            "-c".to_string(),
            "100".to_string(),
            "-w".to_string(),
            "-".to_string(),
            "--".to_string(),
            "host 10.0.0.5 and (tcp port 443 or udp port 53)".to_string(),
        ])
    );
}

#[test]
fn no_filter_no_dashes_and_nothing_after_it() -> TestResult {
    let args = arguments(json!({ "bpfFilter": "" }))?;
    assert!(!args.contains(&"--".to_string()));
    assert_eq!(args.last().map(String::as_str), Some("-"));
    let args = arguments(json!({ "bpfFilter": null }))?;
    assert_eq!(args.last().map(String::as_str), Some("-"));
    Ok(())
}

#[test]
fn an_interface_name_tcpdump_could_read_as_an_option_is_refused() {
    for interface_name in [
        json!("-w"),
        json!("--help"),
        json!("eth0;reboot"),
        json!(""),
        json!("eth 0"),
        json!(5),
        json!(null),
    ] {
        let refused = arguments(json!({ "interfaceName": interface_name }));
        assert!(
            refused.as_ref().is_err_and(|error| error
                .ends_with("is not a network interface name this probe can capture on.")),
            "{interface_name} was let through: {refused:?}"
        );
    }
    assert_eq!(
        arguments(json!({ "interfaceName": "--help" })),
        Err("\"--help\" is not a network interface name this probe can capture on.".to_string())
    );
}

#[test]
fn a_filter_that_is_not_one_is_refused() {
    assert!(arguments(json!({ "bpfFilter": "port 53; reboot" }))
        .is_err_and(|error| error.starts_with("The filter can't contain \";\"")));
    assert_eq!(
        arguments(json!({ "bpfFilter": "-w /tmp/x" })),
        Err("The filter can't start with \"-\".".to_string())
    );
    assert_eq!(
        arguments(json!({ "bpfFilter": 53 })),
        Err("The filter must be text.".to_string())
    );
}

#[test]
fn tcpdump_itself_is_started_by_name_with_no_shell() {
    assert_eq!(
        CaptureCommand::tcpdump(),
        CaptureCommand {
            path: "tcpdump".to_string(),
            prefix_args: Vec::new(),
        }
    );
}

// ---------------------------------------------------------------------------------------------
// What tcpdump says
// ---------------------------------------------------------------------------------------------

#[test]
fn its_routine_lines_are_left_out_and_its_prefix_is_not_repeated() {
    assert_eq!(
        summarize_tool_output(
            "tcpdump: listening on eth0, link-type EN10MB (Ethernet), snapshot length 262144 bytes\n\
             12 packets captured\n\
             12 packets received by filter\n\
             0 packets dropped by kernel\n\
             1 packet captured\n\
             tcpdump: pcap_loop: The interface disappeared\n"
        ),
        "pcap_loop: The interface disappeared"
    );
}

#[test]
fn what_tcpdump_says_is_cut_short() {
    assert_eq!(summarize_tool_output(&"x".repeat(1000)).len(), 300);
}

#[test]
fn a_refused_interface_is_a_capability_to_add() {
    let stderr = "tcpdump: eth0: You don't have permission to perform this capture on that device\n(socket: Operation not permitted)";
    let as_root = Some(ProcessPrivilegeInfo {
        effective_uid: 0,
        cap_eff: Some(0),
        cap_bnd: Some(0),
        no_new_privs: false,
    });
    assert_eq!(
        describe_capture_tool_failure_for_privileges(stderr, Some(1), "eth0", as_root),
        "The probe is not allowed to capture packets on eth0. Run it with the NET_RAW capability, as the packet capture docs show. tcpdump said: eth0: You don't have permission to perform this capture on that device (socket: Operation not permitted)"
    );

    // The container has the capability, and it does not reach the probe.
    let as_non_root_container = Some(ProcessPrivilegeInfo {
        effective_uid: 65532,
        cap_eff: Some(0),
        cap_bnd: Some(0x0000_0000_a804_25fb),
        no_new_privs: true,
    });
    assert_eq!(
        describe_capture_tool_failure_for_privileges(
            stderr,
            Some(1),
            "eth0",
            as_non_root_container
        ),
        "The probe is not allowed to capture packets on eth0. Run it with the NET_RAW capability and as root (--user root with Docker, user: root with Docker Compose, or securityContext.runAsUser: 0 with Kubernetes), as the packet capture docs show. tcpdump said: eth0: You don't have permission to perform this capture on that device (socket: Operation not permitted)"
    );

    // A user other than root needs no root where it has the capability already, or where the
    // capability alone is missing: the image hands it on to tcpdump.
    for mask in [1_u64 << 13, 0] {
        let not_held_back = Some(ProcessPrivilegeInfo {
            effective_uid: 65532,
            cap_eff: Some(mask),
            cap_bnd: Some(mask),
            no_new_privs: false,
        });
        assert_eq!(
            describe_capture_tool_failure_for_privileges(stderr, Some(1), "eth0", not_held_back),
            "The probe is not allowed to capture packets on eth0. Run it with the NET_RAW capability, as the packet capture docs show. tcpdump said: eth0: You don't have permission to perform this capture on that device (socket: Operation not permitted)"
        );
    }
}

#[test]
fn proc_status_parser_reads_effective_uid_and_net_raw_capabilities() {
    let container_non_root = "\
Name:\toneuptime-probe
Uid:\t65532\t65532\t65532\t65532
Gid:\t65532\t65532\t65532\t65532
CapInh:\t0000000000000000
CapPrm:\t0000000000000000
CapEff:\t0000000000000000
CapBnd:\t00000000a80425fb
NoNewPrivs:\t1
";
    let parsed = parse_proc_status_privileges(container_non_root);
    assert_eq!(
        parsed,
        Some(ProcessPrivilegeInfo {
            effective_uid: 65532,
            cap_eff: Some(0),
            cap_bnd: Some(0x0000_0000_a804_25fb),
            no_new_privs: true,
        })
    );
    assert!(parsed.is_some_and(ProcessPrivilegeInfo::is_net_raw_out_of_reach));
    assert!(parsed.is_some_and(ProcessPrivilegeInfo::has_bounding_net_raw));
    assert!(!parsed.is_some_and(ProcessPrivilegeInfo::has_effective_net_raw));

    let container_root = "\
Uid:\t0\t0\t0\t0
CapEff:\t00000000a80425fb
CapBnd:\t00000000a80425fb
";
    let parsed_root = parse_proc_status_privileges(container_root);
    assert!(parsed_root.is_some_and(ProcessPrivilegeInfo::has_effective_net_raw));
    assert!(!parsed_root.is_some_and(ProcessPrivilegeInfo::is_net_raw_out_of_reach));

    assert_eq!(parse_proc_status_privileges("Name:\tonly-name\n"), None);
}

#[test]
fn a_filter_it_cannot_compile_is_the_filter() {
    assert_eq!(
        describe_capture_tool_failure(
            "tcpdump: syntax error in filter expression: syntax error",
            Some(1),
            "eth0"
        ),
        "tcpdump could not use the filter. tcpdump said: syntax error in filter expression: syntax error"
    );
}

#[test]
fn a_missing_interface_or_one_that_is_down() {
    assert_eq!(
        describe_capture_tool_failure("tcpdump: eth9: No such device exists", Some(1), "eth9"),
        "The interface \"eth9\" does not exist on the probe. tcpdump said: eth9: No such device exists"
    );
    assert_eq!(
        describe_capture_tool_failure("tcpdump: eth1: That device is not up", Some(1), "eth1"),
        "The interface \"eth1\" is down. tcpdump said: eth1: That device is not up"
    );
}

#[test]
fn anything_else_in_its_own_words_and_nothing_said_in_the_exit_code() {
    assert_eq!(
        describe_capture_tool_failure("tcpdump: something unusual", Some(2), "eth0"),
        "tcpdump stopped with an error. tcpdump said: something unusual"
    );
    assert_eq!(
        describe_capture_tool_failure("", Some(1), "eth0"),
        "tcpdump stopped (exit code 1) before it captured anything."
    );
    assert_eq!(
        describe_capture_tool_failure("", None, "eth0"),
        "tcpdump stopped (exit code none) before it captured anything."
    );
}

#[test]
fn a_tcpdump_that_is_not_there_or_may_not_be_run() {
    assert_eq!(
        describe_spawn_error(&std::io::Error::from(std::io::ErrorKind::NotFound)),
        "tcpdump is not installed on this probe. Run the official probe image, or install tcpdump where the probe runs."
    );
    assert_eq!(
        describe_spawn_error(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        "The probe is not allowed to run tcpdump."
    );
    assert_eq!(
        describe_spawn_error(&std::io::Error::other("boom")),
        "The probe could not start tcpdump: boom"
    );
}

/// The docs quote these messages (`Docs/Content/<language>/probe/packet-capture.md`,
/// Troubleshooting), so a person can search for the words they see.
#[test]
fn the_messages_the_docs_quote_are_the_ones_the_probe_says() -> TestResult {
    let docs = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/App/FeatureSet/Docs/Content/en/probe/packet-capture.md"),
    )?;
    let permission = describe_capture_tool_failure("permission denied", Some(1), "eth0");
    let filter = describe_capture_tool_failure("syntax error", Some(1), "eth0");
    let missing = describe_capture_tool_failure("No such device exists", Some(1), "eth0");

    assert!(permission.starts_with("The probe is not allowed to capture packets on eth0."));
    assert!(docs.contains(":::details \"The probe is not allowed to capture packets on eth0\""));
    assert!(filter.starts_with("tcpdump could not use the filter."));
    assert!(docs.contains(":::details \"tcpdump could not use the filter\""));
    assert!(missing
        .replace(" \"eth0\"", "")
        .starts_with("The interface does not exist on the probe."));
    assert!(docs.contains(":::details \"The interface does not exist on the probe\""));
    assert!(docs.contains("`--cap-add NET_RAW`"));
    assert!(docs.contains("`--user root`"));
    assert!(docs.contains("`user: root`"));
    assert!(docs.contains("`securityContext.runAsUser: 0`"));
    assert!(docs.contains("runAsUser: 0"));
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Running a capture
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn starts_tcpdump_with_the_arguments_built_for_the_job_and_nothing_else() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let mode = format!("count@{}", fake.args_file().display());
    let result = run(
        &fake,
        &mode,
        json!({ "maxPackets": 2, "bpfFilter": "udp port 53" }),
    )
    .await;
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        fake.args(),
        vec![
            "-i",
            "eth0",
            "-n",
            "-U",
            "-s",
            "262144",
            "-c",
            "2",
            "-w",
            "-",
            "--",
            "udp port 53"
        ]
    );
    Ok(())
}

#[tokio::test]
async fn an_unsafe_interface_or_filter_never_starts_tcpdump() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let result = run(&fake, "count", json!({ "interfaceName": "--version" })).await;
    assert!(result.is_failure);
    assert!(result
        .failure_message
        .as_deref()
        .is_some_and(|message| message
            .contains("is not a network interface name this probe can capture on.")));

    let result = run(&fake, "count", json!({ "bpfFilter": "port 53 `reboot`" })).await;
    assert!(result.is_failure);
    assert!(
        fake.starts().is_empty(),
        "tcpdump was started: {:?}",
        fake.starts()
    );
    Ok(())
}

#[tokio::test]
async fn stops_at_its_packet_limit_with_every_packet_in_a_file_that_reads_back() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let result = run(&fake, "count", json!({ "maxPackets": 25 })).await;
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::PacketLimitReached)
    );
    assert_eq!(result.packet_count, 25);
    let file = result.pcap.ok_or("no file")?;
    assert_eq!(
        pcap::inspect(&file),
        pcap::PcapInspection {
            is_pcap: true,
            packet_count: 25,
            whole_length: file.len(),
            link_type: Some(1),
        }
    );
    Ok(())
}

#[tokio::test]
async fn stops_when_the_file_reaches_its_size_limit_cut_at_the_last_whole_packet_under_it(
) -> TestResult {
    let fake = FakeTcpdump::new()?;
    let limit = 50 * 1024;
    let result = run(
        &fake,
        "burst",
        json!({ "maxFileSizeInBytes": limit, "maxPackets": 1_000_000 }),
    )
    .await;
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::FileSizeLimitReached)
    );
    let file = result.pcap.ok_or("no file")?;
    assert!(file.len() <= limit, "{} bytes past the limit", file.len());
    // A whole packet more would not have fitted.
    assert!(
        file.len() > limit - (16 + 1500),
        "cut short at {}",
        file.len()
    );
    let inspection = pcap::inspect(&file);
    assert!(inspection.is_pcap);
    assert_eq!(inspection.packet_count, result.packet_count);
    assert_eq!(inspection.whole_length, file.len());
    Ok(())
}

#[tokio::test]
async fn stop_from_the_dashboard_ends_it_early_and_keeps_what_it_captured() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(400)).await;
        stopping.cancel();
    });
    let started = Instant::now();
    let result = run_with(
        fake.command("stream"),
        job(json!({})),
        stop,
        Duration::from_secs(2),
    )
    .await;
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::StoppedFromDashboard)
    );
    assert!(result.packet_count > 0);
    let file = result.pcap.ok_or("no file")?;
    assert_eq!(pcap::inspect(&file).packet_count, result.packet_count);
    Ok(())
}

#[tokio::test]
async fn a_capture_stopped_before_it_captured_anything_completes_with_no_file() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let stop = CancellationToken::new();
    stop.cancel();
    let result = run_with(
        fake.command("stream"),
        job(json!({})),
        stop,
        Duration::from_secs(2),
    )
    .await;
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::StoppedFromDashboard)
    );
    assert_eq!(result.packet_count, 0);
    assert_eq!(result.pcap, None);
    Ok(())
}

#[tokio::test]
async fn a_tcpdump_that_will_not_stop_is_killed_after_the_grace_period() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let stop = CancellationToken::new();
    let stopping = stop.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(200)).await;
        stopping.cancel();
    });
    let started = Instant::now();
    let result = run_with(
        fake.command("ignoresigint"),
        job(json!({})),
        stop,
        Duration::from_millis(300),
    )
    .await;
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "took {:?}",
        started.elapsed()
    );
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::StoppedFromDashboard)
    );
    assert!(result.packet_count > 0);
    // Killed, and gone: nothing is left running.
    let pid = std::fs::read_to_string(format!("{}.pid", fake.path.display()))?;
    assert!(
        !std::path::Path::new(&format!("/proc/{}", pid.trim())).exists(),
        "tcpdump {} outlived its capture",
        pid.trim()
    );
    Ok(())
}

#[tokio::test]
async fn stops_when_its_duration_runs_out() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let started = Instant::now();
    let result = run(&fake, "stream", json!({ "maxDurationInSeconds": 5 })).await;
    assert!(
        started.elapsed() >= Duration::from_millis(4900),
        "stopped after {:?}",
        started.elapsed()
    );
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::DurationReached)
    );
    assert!(result.packet_count > 10, "{} packets", result.packet_count);
    Ok(())
}

#[tokio::test]
async fn a_tcpdump_that_stops_by_itself_keeps_what_it_captured_and_says_what_it_said() -> TestResult
{
    let fake = FakeTcpdump::new()?;
    let result = run(&fake, "die", json!({})).await;
    assert!(!result.is_failure, "{result:?}");
    assert_eq!(
        result.end_reason,
        Some(PacketCaptureEndReason::CaptureToolStopped)
    );
    assert_eq!(result.packet_count, 3);
    assert_eq!(
        result.status_message.as_deref(),
        Some("tcpdump stopped by itself: pcap_loop: The interface disappeared")
    );
    Ok(())
}

#[tokio::test]
async fn a_capture_tcpdump_could_not_start_fails_with_what_to_fix() -> TestResult {
    let fake = FakeTcpdump::new()?;
    for (mode, message) in [
        (
            "permission",
            "The probe is not allowed to capture packets on eth0. Run it with the NET_RAW capability",
        ),
        ("nodevice", "The interface \"eth0\" does not exist on the probe."),
        ("badfilter", "tcpdump could not use the filter."),
        (
            "silentfail",
            "tcpdump stopped (exit code 1) before it captured anything.",
        ),
    ] {
        let result = run(&fake, mode, json!({})).await;
        assert!(result.is_failure, "{mode}: {result:?}");
        assert!(
            result
                .failure_message
                .as_deref()
                .is_some_and(|said| said.contains(message)),
            "{mode}: {result:?}"
        );
        assert_eq!(result.pcap, None);
        assert_eq!(result.packet_count, 0);
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_with_no_tcpdump_says_to_install_it() -> TestResult {
    let missing = tempfile::tempdir()?;
    let result = run_with(
        CaptureCommand {
            path: missing
                .path()
                .join("no-such-tcpdump-here")
                .to_string_lossy()
                .into_owned(),
            prefix_args: Vec::new(),
        },
        job(json!({})),
        CancellationToken::new(),
        Duration::from_secs(2),
    )
    .await;
    assert_eq!(
        result,
        PacketCaptureRunResult {
            is_failure: true,
            failure_message: Some("tcpdump is not installed on this probe. Run the official probe image, or install tcpdump where the probe runs.".to_string()),
            pcap: None,
            packet_count: 0,
            end_reason: None,
            status_message: None,
        }
    );
    Ok(())
}

#[tokio::test]
async fn captures_run_side_by_side_each_with_its_own_file() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let (first, second) = tokio::join!(
        run(&fake, "count", json!({ "maxPackets": 3 })),
        run(&fake, "count", json!({ "maxPackets": 7 })),
    );
    assert_eq!(first.packet_count, 3);
    assert_eq!(second.packet_count, 7);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// detectCaptureTool
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn reports_tcpdump_and_its_version_line() -> TestResult {
    let fake = FakeTcpdump::new()?;
    assert_eq!(
        detect_capture_tool(&fake.command("version")).await,
        CaptureToolInfo {
            is_available: true,
            version: Some("tcpdump version 4.99.3".to_string()),
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_tool_that_answers_without_a_version_is_there_with_no_version() -> TestResult {
    let fake = FakeTcpdump::new()?;
    assert_eq!(
        detect_capture_tool(&fake.command("novline")).await,
        CaptureToolInfo {
            is_available: true,
            version: None,
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_tool_that_fails_to_answer_or_is_not_there_is_missing() -> TestResult {
    let fake = FakeTcpdump::new()?;
    assert_eq!(
        detect_capture_tool(&fake.command("noversion")).await,
        CaptureToolInfo::default()
    );
    let missing = tempfile::tempdir()?;
    assert_eq!(
        detect_capture_tool(&CaptureCommand {
            path: missing
                .path()
                .join("no-such-tcpdump-here")
                .to_string_lossy()
                .into_owned(),
            prefix_args: Vec::new(),
        })
        .await,
        CaptureToolInfo::default()
    );
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// The job, against a stand-in for OneUptime
// ---------------------------------------------------------------------------------------------

const PROBE_ID: &str = "11111111-2222-3333-4444-555555555555";
const PROBE_KEY: &str = "a-strong-random-key-for-packet-captures";

/// A stand-in for OneUptime's probe-ingest packet capture routes: it answers each list request
/// with the next answer queued (or nothing to do), and records every request.
#[derive(Clone)]
struct FakeOneUptime {
    lists: Arc<Mutex<Vec<Value>>>,
    list_answers: Arc<Mutex<VecDeque<(StatusCode, Value)>>>,
    /// While set, list requests wait for a permit before they are answered.
    list_gate: Arc<Mutex<Option<Arc<Semaphore>>>>,
    reports: Arc<Mutex<Vec<Value>>>,
    report_answer: Arc<Mutex<(StatusCode, Value)>>,
    /// While set, reports wait for a permit before they are answered.
    report_gate: Arc<Mutex<Option<Arc<Semaphore>>>>,
    report_delay: Arc<Mutex<Duration>>,
    capabilities: Arc<Mutex<Vec<Value>>>,
    capability_answer: Arc<Mutex<(StatusCode, Value)>>,
}

impl Default for FakeOneUptime {
    fn default() -> Self {
        Self {
            lists: Arc::default(),
            list_answers: Arc::default(),
            list_gate: Arc::default(),
            reports: Arc::default(),
            report_answer: Arc::new(Mutex::new((StatusCode::OK, json!({ "result": "ok" })))),
            report_gate: Arc::default(),
            report_delay: Arc::default(),
            capabilities: Arc::default(),
            capability_answer: Arc::new(Mutex::new((
                StatusCode::OK,
                json!({ "isPacketCaptureAvailable": true }),
            ))),
        }
    }
}

async fn wait_for_gate(gate: &Arc<Mutex<Option<Arc<Semaphore>>>>) {
    let gate = gate.lock().clone();
    if let Some(gate) = gate {
        if let Ok(permit) = gate.acquire().await {
            permit.forget();
        }
    }
}

async fn answer_list(
    State(server): State<FakeOneUptime>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    server.lists.lock().push(decode_json_body(&headers, &body));
    wait_for_gate(&server.list_gate).await;
    let (status, answer) = server.list_answers.lock().pop_front().unwrap_or((
        StatusCode::OK,
        json!({ "packetCaptures": [], "stopPacketCaptureIds": [] }),
    ));
    (status, Json(answer)).into_response()
}

async fn answer_report(
    State(server): State<FakeOneUptime>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    server
        .reports
        .lock()
        .push(decode_json_body(&headers, &body));
    wait_for_gate(&server.report_gate).await;
    let delay = *server.report_delay.lock();
    tokio::time::sleep(delay).await;
    let (status, answer) = server.report_answer.lock().clone();
    (status, Json(answer)).into_response()
}

async fn answer_capability(
    State(server): State<FakeOneUptime>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    server
        .capabilities
        .lock()
        .push(decode_json_body(&headers, &body));
    let (status, answer) = server.capability_answer.lock().clone();
    (status, Json(answer)).into_response()
}

impl FakeOneUptime {
    /// Serves it on 127.0.0.1, returning the `ONEUPTIME_URL` a probe talks to it at.
    async fn start(&self) -> Result<String, Box<dyn std::error::Error>> {
        let app = Router::new()
            .route("/probe-ingest/probe/packet-capture/list", post(answer_list))
            .route(
                "/probe-ingest/probe/packet-capture/response/ingest",
                post(answer_report),
            )
            .route(
                "/probe-ingest/probe/packet-capture/capability",
                post(answer_capability),
            )
            .with_state(self.clone());
        Ok(format!("http://{}", serve(app).await?))
    }

    fn answer_next_list(&self, answer: Value) {
        self.list_answers.lock().push_back((StatusCode::OK, answer));
    }

    fn hand_out(&self, jobs: Vec<Value>, stop: Vec<&str>) {
        self.answer_next_list(json!({
            "packetCaptures": jobs,
            "stopPacketCaptureIds": stop,
        }));
    }

    fn reports(&self) -> Vec<Value> {
        self.reports.lock().clone()
    }

    fn lists(&self) -> Vec<Value> {
        self.lists.lock().clone()
    }
}

/// The settings of a probe whose environment is `env`.
fn settings(env: &[(&str, &str)]) -> PacketCaptureSettings {
    read_packet_capture_settings(&EnvSource::from_pairs(env.iter().copied()))
}

/// A probe talking to `base`, with captures on unless `env` says otherwise.
fn probe_at(
    base: &str,
    env: &[(&str, &str)],
) -> Result<PacketCaptures, Box<dyn std::error::Error>> {
    let mut pairs = vec![
        ("ONEUPTIME_URL", base),
        ("PROBE_ID", PROBE_ID),
        ("PROBE_KEY", PROBE_KEY),
        ("PROBE_PACKET_CAPTURE_ENABLED", "true"),
    ];
    pairs.extend_from_slice(env);
    let config = ProbeConfig::from_env(&EnvSource::from_pairs(pairs), None)?;
    let client = ProbeApiClient::new(&config)?;
    Ok(PacketCaptures::new(
        config.packet_capture.clone(),
        client,
        ProbePendingWorkGate::new(),
        ServerBusyTracker::new(),
        Duration::from_millis(config.api_request_timeout_ms),
    ))
}

/// A probe talking to `base` that runs the fake tcpdump in `mode`.
fn probe_running(
    base: &str,
    fake: &FakeTcpdump,
    mode: &str,
    env: &[(&str, &str)],
) -> Result<PacketCaptures, Box<dyn std::error::Error>> {
    Ok(probe_at(base, env)?.with_command(fake.command(mode), Duration::from_secs(2)))
}

/// Waits until every capture the probe is running has been reported.
async fn wait_for_running_captures(
    probe: &PacketCaptures,
) -> Result<(), tokio::time::error::Elapsed> {
    wait_until(&|| probe.running_ids().is_empty()).await
}

/// The pcap file a report carries.
fn uploaded_file(report: &Value) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let text = report["pcapBase64"]
        .as_str()
        .ok_or("no file was uploaded")?;
    Ok(base64::engine::general_purpose::STANDARD.decode(text)?)
}

fn completed(pcap: Option<Vec<u8>>) -> PacketCaptureRunResult {
    PacketCaptureRunResult {
        is_failure: false,
        failure_message: None,
        packet_count: 1,
        pcap,
        end_reason: Some(PacketCaptureEndReason::DurationReached),
        status_message: None,
    }
}

#[tokio::test]
async fn asking_for_work_names_the_captures_it_runs_and_how_many_more_it_can_take() -> TestResult {
    let server = FakeOneUptime::default();
    let probe = probe_at(&server.start().await?, &[])?;
    let _ = probe.fetch(1, &["a".to_string()]).await;

    let lists = server.lists();
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0]["probeId"], json!(PROBE_ID));
    assert_eq!(lists[0]["probeKey"], json!(PROBE_KEY));
    assert_eq!(lists[0]["limit"], json!(1));
    assert_eq!(lists[0]["runningPacketCaptureIds"], json!(["a"]));
    Ok(())
}

#[tokio::test]
async fn reads_the_captures_to_start_and_the_ids_to_stop() -> TestResult {
    let server = FakeOneUptime::default();
    let probe = probe_at(&server.start().await?, &[])?;
    server.answer_next_list(json!({
        "packetCaptures": [job(json!({ "id": "a" }))],
        "stopPacketCaptureIds": ["b", 7],
    }));
    assert_eq!(
        probe.fetch(2, &[]).await,
        PacketCaptureList {
            packet_captures: vec![job(json!({ "id": "a" }))],
            stop_packet_capture_ids: vec!["b".to_string()],
        }
    );
    Ok(())
}

#[tokio::test]
async fn a_server_older_than_packet_capture_or_no_server_at_all_is_no_work_and_logged() -> TestResult
{
    let (logs, _guard) = capture_logs();
    let server = FakeOneUptime::default();
    let probe = probe_at(&server.start().await?, &[])?;
    server
        .list_answers
        .lock()
        .push_back((StatusCode::NOT_FOUND, json!({ "message": "Not Found" })));
    assert_eq!(probe.fetch(2, &[]).await, PacketCaptureList::default());
    assert_eq!(
        logs.count("Packet capture list request failed: HTTP 404 - Not Found. A server older than packet capture answers 404 here."),
        1
    );

    let nobody = probe_at("http://127.0.0.1:1", &[])?;
    assert_eq!(nobody.fetch(2, &[]).await, PacketCaptureList::default());
    assert_eq!(logs.count("Error fetching packet captures"), 1);
    Ok(())
}

#[test]
fn a_finished_capture_is_completed_with_its_file_as_base64_and_why_it_stopped() {
    let file = vec![0xd4, 0xc3, 0xb2, 0xa1];
    let result = PacketCaptureRunResult {
        end_reason: Some(PacketCaptureEndReason::CaptureToolStopped),
        status_message: Some("tcpdump stopped by itself: gone".to_string()),
        ..completed(Some(file.clone()))
    };
    assert_eq!(
        to_report("a", &result),
        json!({
            "packetCaptureId": "a",
            "status": "Completed",
            "endReason": "CaptureToolStopped",
            "statusMessage": "tcpdump stopped by itself: gone",
            "pcapBase64": base64::engine::general_purpose::STANDARD.encode(&file),
        })
    );
}

#[test]
fn one_that_matched_nothing_is_completed_with_no_file() {
    assert_eq!(
        to_report(
            "a",
            &PacketCaptureRunResult {
                is_failure: false,
                pcap: None,
                packet_count: 0,
                ..PacketCaptureRunResult::default()
            }
        ),
        json!({ "packetCaptureId": "a", "status": "Completed" })
    );
}

#[test]
fn one_that_could_not_run_is_failed_with_why() {
    assert_eq!(
        to_report(
            "a",
            &super::runner::failed("tcpdump could not use the filter.")
        ),
        json!({
            "packetCaptureId": "a",
            "status": "Failed",
            "statusMessage": "tcpdump could not use the filter.",
        })
    );
    assert_eq!(
        to_report(
            "a",
            &PacketCaptureRunResult {
                is_failure: true,
                ..PacketCaptureRunResult::default()
            }
        )["statusMessage"],
        json!("The probe could not run this capture.")
    );
}

#[tokio::test]
async fn a_report_is_posted_with_room_for_a_large_file_a_long_deadline() -> TestResult {
    let (logs, _guard) = capture_logs();
    let server = FakeOneUptime::default();
    // An upload answered after the probe's own request timeout is still taken.
    *server.report_delay.lock() = Duration::from_millis(1500);
    let probe = probe_at(
        &server.start().await?,
        &[("PROBE_API_REQUEST_TIMEOUT_IN_MS", "1000")],
    )?;
    probe
        .report(to_report("a", &completed(Some(pcap::sample(1, 60)))))
        .await;

    let reports = server.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["probeId"], json!(PROBE_ID));
    assert_eq!(reports[0]["probeKey"], json!(PROBE_KEY));
    assert_eq!(reports[0]["packetCaptureId"], json!("a"));
    assert_eq!(reports[0]["status"], json!("Completed"));
    assert_eq!(logs.count("Failed to report packet capture"), 0);
    assert_eq!(UPLOAD_TIMEOUT, Duration::from_secs(8 * 60));
    Ok(())
}

#[tokio::test]
async fn a_refused_report_is_logged_not_retried() -> TestResult {
    let (logs, _guard) = capture_logs();
    let server = FakeOneUptime::default();
    *server.report_answer.lock() = (
        StatusCode::BAD_REQUEST,
        json!({ "message": "No running packet capture with this id for this probe. It may have been stopped, deleted or timed out." }),
    );
    let probe = probe_at(&server.start().await?, &[])?;
    probe.report(to_report("a", &completed(None))).await;

    assert_eq!(server.reports().len(), 1);
    assert_eq!(
        logs.count("Packet capture a report was rejected: HTTP 400 - No running packet capture with this id for this probe."),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_tick_starts_what_it_was_handed_held_to_the_probe_s_limits_and_reports_it_as_it_ends(
) -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    // The server asks for 25 MB; this probe's operator allows 1 MB.
    let probe = probe_running(
        &server.start().await?,
        &fake,
        "burst",
        &[("PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB", "1")],
    )?;
    server.hand_out(
        vec![job(json!({
            "id": "a",
            "maxPackets": 1_000_000,
            "maxFileSizeInBytes": 25 * 1024 * 1024,
        }))],
        vec![],
    );

    assert_eq!(probe.fetch_and_run().await, 1);
    assert_eq!(probe.running_ids(), vec!["a".to_string()]);
    wait_for_running_captures(&probe).await?;

    let reports = server.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["packetCaptureId"], json!("a"));
    assert_eq!(reports[0]["status"], json!("Completed"));
    assert_eq!(reports[0]["endReason"], json!("FileSizeLimitReached"));
    let file = uploaded_file(&reports[0])?;
    assert!(file.len() <= 1024 * 1024, "{} bytes", file.len());
    assert!(
        file.len() > 1024 * 1024 - (16 + 1500),
        "{} bytes",
        file.len()
    );
    assert_eq!(pcap::inspect(&file).whole_length, file.len());
    // What the probe uploads is the file and why it stopped: OneUptime counts the packets.
    assert!(reports[0].get("packetCount").is_none());
    assert!(probe.running_ids().is_empty());
    Ok(())
}

#[tokio::test]
async fn every_tick_names_its_running_captures_and_asks_only_for_the_slots_it_has_free(
) -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(&server.start().await?, &fake, "stream", &[])?;
    server.hand_out(vec![job(json!({ "id": "a" }))], vec![]);
    probe.fetch_and_run().await;

    probe.fetch_and_run().await;
    let lists = server.lists();
    assert_eq!(lists[0]["limit"], json!(PACKET_CAPTURE_PROBE_CONCURRENCY));
    assert_eq!(lists[0]["runningPacketCaptureIds"], json!([]));
    assert_eq!(lists[1]["runningPacketCaptureIds"], json!(["a"]));
    assert_eq!(
        lists[1]["limit"],
        json!(PACKET_CAPTURE_PROBE_CONCURRENCY - 1)
    );

    server.hand_out(vec![], vec!["a"]);
    probe.fetch_and_run().await;
    wait_for_running_captures(&probe).await?;
    Ok(())
}

#[tokio::test]
async fn a_capture_being_uploaded_is_still_named_so_the_server_knows_it_is_alive() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let gate = Arc::new(Semaphore::new(0));
    *server.report_gate.lock() = Some(Arc::clone(&gate));
    let probe = probe_running(&server.start().await?, &fake, "count", &[])?;
    server.hand_out(vec![job(json!({ "id": "a", "maxPackets": 2 }))], vec![]);
    probe.fetch_and_run().await;

    // The capture is over; its report is on its way and has not been answered.
    wait_until(&|| server.reports().len() == 1).await?;
    probe.fetch_and_run().await;
    assert_eq!(
        server
            .lists()
            .last()
            .map(|list| list["runningPacketCaptureIds"].clone()),
        Some(json!(["a"]))
    );

    gate.add_permits(1);
    wait_for_running_captures(&probe).await?;
    assert!(probe.running_ids().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_running_capture_the_server_names_is_stopped_and_keeps_what_it_captured() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(&server.start().await?, &fake, "stream", &[])?;
    server.hand_out(vec![job(json!({ "id": "a" }))], vec![]);
    probe.fetch_and_run().await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(server.reports().is_empty());

    server.hand_out(vec![], vec!["a", "zz"]);
    probe.fetch_and_run().await;
    wait_for_running_captures(&probe).await?;

    let reports = server.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["status"], json!("Completed"));
    assert_eq!(reports[0]["endReason"], json!("StoppedFromDashboard"));
    assert!(pcap::inspect(&uploaded_file(&reports[0])?).packet_count > 0);
    Ok(())
}

#[tokio::test]
async fn never_more_than_two_at_once_a_capture_past_that_is_answered_failed_not_dropped(
) -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(&server.start().await?, &fake, "stream", &[])?;
    server.hand_out(
        vec![
            job(json!({ "id": "a" })),
            job(json!({ "id": "b" })),
            job(json!({ "id": "c" })),
        ],
        vec![],
    );
    assert_eq!(probe.fetch_and_run().await, 3);

    assert_eq!(probe.running_ids(), vec!["a".to_string(), "b".to_string()]);
    let reports = server.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["packetCaptureId"], json!("c"));
    assert_eq!(reports[0]["status"], json!("Failed"));
    assert_eq!(
        reports[0]["statusMessage"],
        json!("The probe is already running 2 captures.")
    );

    server.hand_out(vec![], vec!["a", "b"]);
    probe.fetch_and_run().await;
    wait_for_running_captures(&probe).await?;
    assert_eq!(server.reports().len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_capture_it_is_already_running_is_not_started_twice() -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(&server.start().await?, &fake, "stream", &[])?;
    server.hand_out(vec![job(json!({ "id": "a" }))], vec![]);
    probe.fetch_and_run().await;
    server.hand_out(vec![job(json!({ "id": "a" }))], vec![]);
    probe.fetch_and_run().await;
    wait_until(&|| !fake.starts().is_empty()).await?;

    server.hand_out(vec![], vec!["a"]);
    probe.fetch_and_run().await;
    wait_for_running_captures(&probe).await?;
    assert_eq!(fake.starts(), vec!["stream".to_string()]);
    Ok(())
}

#[tokio::test]
async fn a_capture_handed_out_with_no_id_is_skipped_with_a_line_in_the_log() -> TestResult {
    let (logs, _guard) = capture_logs();
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(&server.start().await?, &fake, "count", &[])?;
    server.hand_out(vec![job(json!({ "id": "" }))], vec![]);
    probe.fetch_and_run().await;

    assert!(probe.running_ids().is_empty());
    assert_eq!(
        logs.count("Skipping a packet capture the server handed out with no id."),
        1
    );
    assert!(fake.starts().is_empty());
    assert!(server.reports().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_run_that_breaks_is_answered_failed_with_why() -> TestResult {
    let server = FakeOneUptime::default();
    #[allow(clippy::panic)]
    let breaking: CaptureRunner = Arc::new(|_options| Box::pin(async { panic!("out of memory") }));
    let probe = probe_at(&server.start().await?, &[])?.with_runner(breaking);
    server.hand_out(vec![job(json!({ "id": "a" }))], vec![]);
    probe.fetch_and_run().await;
    wait_for_running_captures(&probe).await?;

    let reports = server.reports();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0]["packetCaptureId"], json!("a"));
    assert_eq!(reports[0]["status"], json!("Failed"));
    assert_eq!(
        reports[0]["statusMessage"],
        json!("The probe could not run this capture: out of memory")
    );
    Ok(())
}

#[tokio::test]
async fn a_tick_while_the_last_one_s_request_is_still_out_is_skipped() -> TestResult {
    let server = FakeOneUptime::default();
    let gate = Arc::new(Semaphore::new(0));
    *server.list_gate.lock() = Some(Arc::clone(&gate));
    let probe = probe_at(&server.start().await?, &[])?;

    let first = tokio::spawn({
        let probe = probe.clone();
        async move { probe.fetch_and_run().await }
    });
    wait_until(&|| server.lists().len() == 1).await?;
    assert_eq!(probe.fetch_and_run().await, 0);
    assert_eq!(server.lists().len(), 1);

    gate.add_permits(1);
    first.await?;
    // Once it is answered, the next tick asks again.
    *server.list_gate.lock() = None;
    probe.fetch_and_run().await;
    assert_eq!(server.lists().len(), 2);
    Ok(())
}

#[tokio::test]
async fn with_captures_off_nothing_is_asked_for() -> TestResult {
    let server = FakeOneUptime::default();
    let base = server.start().await?;
    for enabled in ["false", "1", ""] {
        let probe = probe_at(&base, &[("PROBE_PACKET_CAPTURE_ENABLED", enabled)])?;
        assert_eq!(probe.poll_once(1_000).await, 0);
    }
    assert!(server.lists().is_empty());

    let probe = probe_at(&base, &[])?;
    probe.poll_once(1_000).await;
    assert_eq!(server.lists().len(), 1);
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// What the probe says it can capture on
// ---------------------------------------------------------------------------------------------

fn interfaces() -> Vec<CaptureInterfaceInfo> {
    vec![
        CaptureInterfaceInfo {
            name: "any".to_string(),
            addresses: Vec::new(),
            is_up: Some(true),
            is_loopback: Some(false),
        },
        CaptureInterfaceInfo {
            name: "eth0".to_string(),
            addresses: vec!["10.0.0.2/24".to_string()],
            is_up: Some(true),
            is_loopback: Some(false),
        },
    ]
}

fn tcpdump_4_99() -> CaptureToolInfo {
    CaptureToolInfo {
        is_available: true,
        version: Some("tcpdump version 4.99.3".to_string()),
    }
}

#[test]
fn captures_on_tcpdump_its_version_the_interfaces_and_the_limits() {
    assert_eq!(
        capability_json(
            &settings(&[("PROBE_PACKET_CAPTURE_ENABLED", "true")]),
            &tcpdump_4_99(),
            &interfaces()
        ),
        json!({
            "isEnabled": true,
            "isToolAvailable": true,
            "toolVersion": "tcpdump version 4.99.3",
            "interfaces": [
                { "name": "any", "addresses": [], "isUp": true, "isLoopback": false },
                { "name": "eth0", "addresses": ["10.0.0.2/24"], "isUp": true, "isLoopback": false },
            ],
            "limits": { "maxDurationInSeconds": 1800, "maxPackets": 1_000_000, "maxFileSizeInMB": 25 },
        })
    );
}

#[test]
fn the_operator_s_lower_maximums_are_what_it_reports() {
    let capability = capability_json(
        &settings(&[
            ("PROBE_PACKET_CAPTURE_ENABLED", "true"),
            ("PROBE_PACKET_CAPTURE_MAX_DURATION_IN_SECONDS", "300"),
            ("PROBE_PACKET_CAPTURE_MAX_FILE_SIZE_IN_MB", "5"),
        ]),
        &tcpdump_4_99(),
        &interfaces(),
    );
    assert_eq!(
        capability["limits"],
        json!({ "maxDurationInSeconds": 300, "maxPackets": 1_000_000, "maxFileSizeInMB": 5 })
    );
}

#[test]
fn with_no_tcpdump_it_says_so_with_no_version() {
    let capability = capability_json(
        &settings(&[("PROBE_PACKET_CAPTURE_ENABLED", "true")]),
        &CaptureToolInfo::default(),
        &interfaces(),
    );
    assert_eq!(capability["isEnabled"], json!(true));
    assert_eq!(capability["isToolAvailable"], json!(false));
    assert!(capability.get("toolVersion").is_none());
}

#[tokio::test]
async fn the_report_is_posted_to_the_capability_route_authenticated_as_this_probe() -> TestResult {
    // This host's own interfaces, by the names tcpdump knows them by.
    let interfaces_of_host = || -> Vec<String> {
        let entries = std::fs::read_dir("/sys/class/net").into_iter().flatten();
        entries
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| crate::interface_addresses::is_valid_capture_interface_name(name))
            .collect()
    };
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(&server.start().await?, &fake, "version", &[])?;
    let before = interfaces_of_host();
    probe.report_capability_once().await?;
    let after = interfaces_of_host();

    let sent = server.capabilities.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["probeId"], json!(PROBE_ID));
    assert_eq!(sent[0]["probeKey"], json!(PROBE_KEY));
    let capability = &sent[0]["packetCaptureCapability"];
    assert_eq!(capability["isEnabled"], json!(true));
    assert_eq!(capability["isToolAvailable"], json!(true));
    assert_eq!(capability["toolVersion"], json!("tcpdump version 4.99.3"));
    assert_eq!(
        capability["limits"],
        json!({ "maxDurationInSeconds": 1800, "maxPackets": 1_000_000, "maxFileSizeInMB": 25 })
    );
    let names: Vec<&str> = capability["interfaces"]
        .as_array()
        .map(|interfaces| {
            interfaces
                .iter()
                .filter_map(|i| i["name"].as_str())
                .collect()
        })
        .unwrap_or_default();
    if cfg!(target_os = "linux") {
        assert_eq!(names.first(), Some(&"any"));
        // Every interface this host has is offered, by its own name, as far as a report holds
        // them. A host that runs containers can have more, and they come and go meanwhile.
        let missing: Vec<&String> = before
            .iter()
            .filter(|name| after.contains(name) && !names.contains(&name.as_str()))
            .collect();
        assert!(
            missing.is_empty()
                || names.len() == crate::interface_addresses::MAX_REPORTED_CAPTURE_INTERFACES,
            "{missing:?} missing: {names:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_probe_with_captures_off_still_reports_and_looks_at_neither_tcpdump_nor_its_interfaces(
) -> TestResult {
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    let probe = probe_running(
        &server.start().await?,
        &fake,
        "version",
        &[("PROBE_PACKET_CAPTURE_ENABLED", "false")],
    )?;
    probe.report_capability_once().await?;

    let sent = server.capabilities.lock().clone();
    assert_eq!(
        sent.first()
            .map(|body| body["packetCaptureCapability"].clone()),
        Some(json!({
            "isEnabled": false,
            "isToolAvailable": false,
            "interfaces": [],
            "limits": { "maxDurationInSeconds": 1800, "maxPackets": 1_000_000, "maxFileSizeInMB": 25 },
        }))
    );
    assert!(
        fake.starts().is_empty(),
        "tcpdump was run: {:?}",
        fake.starts()
    );
    Ok(())
}

#[tokio::test]
async fn what_the_server_says_the_operator_should_hear_is_logged_once() -> TestResult {
    let (logs, _guard) = capture_logs();
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    *server.capability_answer.lock() = (
        StatusCode::OK,
        json!({
            "isPacketCaptureAvailable": false,
            "message": "Packet capture runs only on a project's own probes. This is a global probe, so its captures stay off.",
        }),
    );
    let probe = probe_running(&server.start().await?, &fake, "version", &[])?;
    probe.report_capability_once().await?;
    probe.report_capability_once().await?;

    assert_eq!(server.capabilities.lock().len(), 2);
    assert_eq!(
        logs.count("Packet capture: Packet capture runs only on a project's own probes. This is a global probe, so its captures stay off."),
        1
    );
    Ok(())
}

#[tokio::test]
async fn a_capability_report_an_older_server_refuses_or_nobody_answers_is_logged() -> TestResult {
    let (logs, _guard) = capture_logs();
    let fake = FakeTcpdump::new()?;
    let server = FakeOneUptime::default();
    *server.capability_answer.lock() = (StatusCode::NOT_FOUND, json!({ "message": "Not Found" }));
    let probe = probe_running(&server.start().await?, &fake, "version", &[])?;
    assert!(probe.report_capability_once().await.is_err());
    assert_eq!(
        logs.count("Packet capture report was not accepted: HTTP 404 - Not Found. A server older than packet capture answers 404 here; upgrade it to start captures from the dashboard."),
        1
    );

    let nobody = probe_at("http://127.0.0.1:1", &[])?
        .with_command(fake.command("version"), Duration::from_secs(2));
    assert!(nobody.report_capability_once().await.is_err());
    assert_eq!(
        logs.count("Failed to report this probe's packet capture capability"),
        1
    );
    Ok(())
}
