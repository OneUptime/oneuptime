//! Which of the network devices whose polls start together share an `fping` (#18719), and how
//! often a device is tried before it is offline (#19268).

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
    let silent = "No ICMP echo reply from 10.0.0.9 (2 sent)".to_string();
    assert_eq!(read[1], (None, silent));
    assert!(read
        .iter()
        .all(|(rtt, cause)| rtt.is_some() == cause.is_empty()));
    assert_eq!(
        fpings(&dir),
        ["-4 -C 2 -p 1000 -t 5000 -i 1 10.0.0.1 10.0.0.2 10.0.0.9"]
    );
    // `fping` was the first try of the one that shared it.
    let alone = pinged_alone(&dir, "ping");
    assert_eq!(alone, ["10.0.0.9", "127.0.0.1", "127.0.0.1"]);
    assert_eq!(pinged_alone(&dir, "ping6"), ["::1", "::1"]);

    // One that is polled alone.
    let read = poll(&exec, &["10.0.0.1"]).await?;
    assert_eq!(read[0].0, None);
    assert_eq!(fpings(&dir).len(), 1);
    assert_eq!(pinged_alone(&dir, "ping").len(), alone.len() + 2);
    Ok(())
}

#[tokio::test]
async fn a_device_that_answers_the_second_try_alone_is_online() -> TestResult {
    // Nobody answers the first `ping` that is started for them.
    let ping = format!(
        r#"printf '%s LANG=%s\n' "$*" "$LANG" >> "$0.args"
for device in "$@"; do :; done
if [ -e "$0.$device" ]; then
  cat <<'OUTPUT'
{PING_ANSWERED}
OUTPUT
  exit 0
fi
touch "$0.$device"
cat <<'OUTPUT'
{PING_UNANSWERED}
OUTPUT
exit 1"#
    );
    let dir = tempfile::tempdir()?;
    for program in ["ping", "ping6"] {
        write_script(dir.path(), program, &ping)?;
    }
    let exec = executor()?
        .with_host_resolver(FakeResolver::answering(&[[127, 0, 0, 1].into()]))
        .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(5)));
    let read = poll(&exec, &["10.0.0.1", "switch.example.com", "::1"]).await?;
    assert_eq!(read, vec![(Some(0.05), String::new()); 3]);
    let runs_with = |program: &str, echoes: &str| -> std::io::Result<usize> {
        let noted = std::fs::read_to_string(dir.path().join(format!("{program}.args")))?;
        Ok(noted.lines().filter(|args| args.contains(echoes)).count())
    };
    let two_echoes = " -c 2 -s 56 -i 1 ";
    assert_eq!(runs_with("ping", two_echoes)?, 4);
    assert_eq!(runs_with("ping6", two_echoes)?, 2);

    // Whoever presses the Ping button waits for the answer: five echoes, once.
    let job = json!({ "id": "a-ping", "diagnosticType": "Ping", "hostname": "10.0.0.2" });
    let report = run_network_device_diagnostic(&exec, &job).await;
    let report = report.ok_or("a report")?;
    assert_eq!(report["pingResult"]["isOnline"], false, "{report}");
    assert_eq!(runs_with("ping", " -c 5 -s 56 -i 0.2 ")?, 1);
    assert_eq!(pinged_alone(&dir, "ping").len(), 4 + 1);
    Ok(())
}

#[tokio::test]
async fn the_name_of_a_device_is_looked_up_again_whatever_its_snmp_settings_say() -> TestResult {
    let dir = tempfile::tempdir()?;
    fake_ping(dir.path(), "ping", PING_ANSWERED, 0)?;
    for snmp in [Value::Null, json!({ "timeout": 500, "retries": 0 })] {
        for (failures, is_online) in [(1, true), (2, false)] {
            let lookups = Arc::new(AtomicUsize::new(0));
            let names = AnsweringLate {
                failures,
                answer: [127, 0, 0, 1].into(),
                lookups: Arc::clone(&lookups),
            };
            let exec = executor()?
                .with_host_resolver(names)
                .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(5)));
            let device: DevicePollConfig = serde_json::from_value(json!({
                "networkDeviceId": "a-switch",
                "hostname": "switch.example.com",
                "pollMode": "ping",
                "snmpMonitor": snmp,
            }))?;
            let report = poll_network_device(&exec, &device).await;
            let report = report.ok_or("a report")?;
            assert_eq!(report.is_online, is_online, "{report:?}");
            assert_eq!(lookups.load(Ordering::SeqCst), 2, "{snmp}");
        }
    }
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
        // Each device twice, as neither answers.
        assert_eq!(pinged_alone(&dir, "ping").len(), 4 * polls);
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
