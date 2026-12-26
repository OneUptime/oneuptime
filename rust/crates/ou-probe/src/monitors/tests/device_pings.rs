//! Which of the network devices whose polls start together share an `fping` (#18719).

use super::*;
use futures::future::join_all;

/// Every device answers both echoes, but for 10.0.0.9.
const FPING: &str = r#"echo "$*" >> "$0.args"
shift 9
for device in "$@"; do
  case "$device" in
    10.0.0.9) outcome='timed out (NaN avg, 100% loss)' ;;
    *) outcome='64 bytes, 0.5 ms (0.5 avg, 0% loss)' ;;
  esac
  echo "$device : [0], $outcome"
  echo "$device : [1], $outcome"
done"#;

/// A `ping` and a `ping6` that get no answer from anybody, and that `fping` if it is there.
fn programs(has_fping: bool) -> std::io::Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    for program in ["ping", "ping6"] {
        fake_ping(dir.path(), program, PING_UNANSWERED, 1)?;
    }
    if has_fping {
        write_script(dir.path(), "fping", FPING)?;
    }
    Ok(dir)
}

/// The devices that `ping` or `ping6` was started for.
fn pinged_alone(programs: &tempfile::TempDir, program: &str) -> Vec<String> {
    let noted = programs.path().join(format!("{program}.args"));
    let noted = std::fs::read_to_string(noted).unwrap_or_default();
    let device = |line: &str| line.split(' ').rev().nth(1).map(str::to_string);
    let mut devices: Vec<String> = noted.lines().filter_map(device).collect();
    devices.sort_unstable();
    devices
}

/// What each `fping` was started with.
fn fpings(programs: &tempfile::TempDir) -> Vec<String> {
    let noted = std::fs::read_to_string(programs.path().join("fping.args")).unwrap_or_default();
    noted.lines().map(str::to_string).collect()
}

/// Polls the devices at `hosts` at the same time: the round-trip time of each, and why it is
/// offline.
async fn poll(
    exec: &MonitorExecutor,
    hosts: &[&str],
) -> Result<Vec<(Option<f64>, String)>, crate::test_support::BoxError> {
    let mut devices: Vec<DevicePollConfig> = Vec::new();
    for host in hosts {
        let device = json!({ "networkDeviceId": host, "hostname": host, "pollMode": "ping" });
        devices.push(serde_json::from_value(device)?);
    }
    let polls = devices
        .iter()
        .map(|device| poll_network_device(exec, device));
    let mut read = Vec::new();
    for report in join_all(polls).await {
        let ping = report.ok_or("a report")?.ping_response;
        read.push((ping.avg_rtt_ms, ping.failure_cause.unwrap_or_default()));
    }
    Ok(read)
}

#[tokio::test]
async fn a_device_that_cannot_share_an_fping_or_is_silent_is_pinged_with_ping() -> TestResult {
    let dir = programs(true)?;
    let exec = executor()?
        .with_host_resolver(FakeResolver::answering(&[[127, 0, 0, 1].into()]))
        .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(5)));
    let hosts = [
        "10.0.0.1",
        "10.0.0.9",
        "switch.example.com",
        "::1",
        "10.0.0.2",
    ];
    let read = poll(&exec, &hosts).await?;
    let answered = (Some(0.5), String::new());
    assert_eq!([&read[0], &read[4]], [&answered, &answered]);
    let silent = "No ICMP echo reply from 10.0.0.9 (5 sent)".to_string();
    assert_eq!(read[1], (None, silent));
    assert!(read
        .iter()
        .all(|(rtt, cause)| rtt.is_some() == cause.is_empty()));
    assert_eq!(
        fpings(&dir),
        ["-4 -C 2 -p 1000 -t 5000 -i 1 10.0.0.1 10.0.0.2 10.0.0.9"]
    );
    assert_eq!(pinged_alone(&dir, "ping"), ["10.0.0.9", "127.0.0.1"]);
    assert_eq!(pinged_alone(&dir, "ping6"), ["::1"]);

    // One that is polled alone.
    let read = poll(&exec, &["10.0.0.1"]).await?;
    assert_eq!(read[0].0, None);
    assert_eq!(fpings(&dir).len(), 1);
    assert_eq!(pinged_alone(&dir, "ping").len(), 3);
    Ok(())
}

#[tokio::test]
async fn a_probe_without_fping_or_without_pings_starts_none() -> TestResult {
    let hosts = ["127.0.0.1", "127.0.0.2"];
    let policy = SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.0/8").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let dir = programs(false)?;
    let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
    let exec = executor()?.with_ssrf_policy(policy);
    let without_fping = exec.clone().with_ping_program(program);
    for polls in 1..=2 {
        assert_eq!(poll(&without_fping, &hosts).await?[1].0, None);
        assert_eq!(pinged_alone(&dir, "ping").len(), 2 * polls);
    }

    // It connects to a port of each device, which refuses that here and so is there.
    let dir = programs(true)?;
    let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
    let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
    let icmp = IcmpCapability::looking_at(Vec::new()).with_fallback_port(closed.port());
    let online_check = OnlineCheck::new(false, true, SsrfPolicy::default());
    icmp.decide_at_start(&online_check).await;
    let without_pings = exec.with_ping_program(program).with_icmp_capability(icmp);
    for (_, cause) in poll(&without_pings, &hosts).await? {
        assert_eq!(cause, "");
    }
    assert_eq!(fpings(&dir), Vec::<String>::new());
    assert_eq!(pinged_alone(&dir, "ping"), Vec::<String>::new());
    Ok(())
}
