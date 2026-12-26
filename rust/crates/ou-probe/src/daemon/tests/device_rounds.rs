//! What the polls of many devices cost the probe and the devices (#18719).

use super::*;
use crate::monitors::ping::PingProgram;
use crate::test_support::{held, loopback_ssrf_policy, write_script, SnmpAgent};

const LLDP: &str = "1.0.8802.1.1.2.1.4";
const CDP: &str = "1.3.6.1.4.1.9.9.23.1.2";

/// A switch with one port, and one neighbour at it.
fn switch() -> Option<Vec<SnmpVarbind>> {
    held(&json!([
        ["1.3.6.1.2.1.1.3.0", "TimeTicks", 100_000],
        ["1.3.6.1.2.1.2.2.1.2.1", "OctetString", "ge-0/0/1"],
        ["1.3.6.1.2.1.2.2.1.7.1", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.8.1", "Integer", 1],
        [
            format!("{LLDP}.1.1.5.0.1.1"),
            "OctetString",
            { "hex": "aabbccddeeff" }
        ],
        [format!("{LLDP}.1.1.9.0.1.1"), "OctetString", "core-01"],
        [format!("{CDP}.1.1.6.1.1"), "OctetString", "core-01"],
    ]))
}

/// The devices of a OneUptime, which are due whenever it is asked, and what was reported of them.
#[derive(Clone, Default)]
struct Devices {
    due: Arc<Mutex<Vec<Value>>>,
    reports: Arc<Mutex<Vec<Value>>>,
    /// Refuses the reports.
    is_busy: Arc<AtomicBool>,
}

impl Devices {
    fn of(name: &str, agents: &[SnmpAgent]) -> Self {
        let devices = Self::default();
        let due = agents.iter().zip(1..).map(|(agent, number)| {
            json!({
                "networkDeviceId": format!("{name}-{number}"),
                "hostname": format!("10.0.0.{number}"),
                "pollMode": "snmp",
                "snmpMonitor": {
                    "snmpVersion": "2c", "communityString": "public",
                    "hostname": "127.0.0.1", "port": agent.address.port(),
                    "timeout": 5000, "retries": 0, "monitorInterfaces": true
                }
            })
        });
        devices.due.lock().extend(due);
        devices
    }

    fn routes(&self) -> Router {
        let (devices, reported) = (self.clone(), self.clone());
        Router::new()
            .route(
                "/probe-ingest/probe/network-device/list",
                post(move || async move {
                    let due = devices.due.lock().clone();
                    Json(json!({ "devices": due, "isFullBatch": false }))
                }),
            )
            .route(
                "/probe-ingest/probe/network-device/response/ingest-batch",
                post(move |Json(body): Json<Value>| async move {
                    if reported.is_busy.load(Ordering::SeqCst) {
                        return (StatusCode::FORBIDDEN, Json(json!({})));
                    }
                    let reports = body["responses"].as_array().cloned().unwrap_or_default();
                    reported.reports.lock().extend(reports);
                    (StatusCode::OK, Json(json!({ "ok": true })))
                }),
            )
    }
}

/// The probe of the OneUptime at `app`. Its `fping` gets an answer from every device, and both
/// programs note each time they are started in `programs`.
async fn probe_of(
    app: Router,
    programs: &std::path::Path,
) -> Result<ProbeDaemon, Box<dyn std::error::Error>> {
    let fping = r#"echo fping >> "$(dirname "$0")/started"
shift 9
for echo in 0 1; do
  for device in "$@"; do
    echo "$device : [$echo], 64 bytes, 0.5 ms (0.5 avg, 0% loss)"
  done
done"#;
    write_script(programs, "fping", fping)?;
    write_script(
        programs,
        "ping",
        r#"echo ping >> "$(dirname "$0")/started""#,
    )?;
    let settings = [("PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS", "0")];
    let cfg = daemon_config(&format!("http://{}", serve(app).await?), &settings)?;
    let executor = MonitorExecutor::from_config(&cfg)
        .with_ssrf_policy(loopback_ssrf_policy())
        .with_ping_program(PingProgram::in_dir(programs, Duration::from_secs(5)));
    Ok(ProbeDaemon::new(cfg)?.with_executor(executor))
}

async fn switches(count: usize) -> Result<Vec<SnmpAgent>, Box<dyn std::error::Error>> {
    let mut agents = Vec::new();
    for _ in 0..count {
        agents.push(SnmpAgent::holding(switch().ok_or("a switch")?).await?);
    }
    Ok(agents)
}

/// How often a switch was asked for something under `root` since the last time.
fn asked_for(asked: &[String], root: &str) -> usize {
    let is_under = |oid: &&String| oid.starts_with(&format!("{root}."));
    asked.iter().filter(is_under).count()
}

#[tokio::test]
async fn ten_polls_of_ten_devices_start_ten_fpings_and_ask_each_for_its_neighbours_once(
) -> TestResult {
    let programs = tempfile::tempdir()?;
    let agents = switches(10).await?;
    let devices = Devices::of("ten-times-ten", &agents);
    let probe = probe_of(devices.routes(), programs.path()).await?;
    let mut asked: Vec<Vec<String>> = vec![Vec::new(); 10];
    let mut first_requests = 0;
    for round in 0..10 {
        assert_eq!(probe.poll_and_execute_network_devices_once().await?, 10);
        for (agent, asked) in agents.iter().zip(&mut asked) {
            asked.extend(agent.asked());
            if round == 0 {
                first_requests += asked_for(asked, LLDP) + asked_for(asked, CDP);
            }
        }
    }
    let started = std::fs::read_to_string(programs.path().join("started"))?;
    assert_eq!(started, "fping\n".repeat(10));

    let requests = asked
        .iter()
        .map(|asked| asked_for(asked, LLDP) + asked_for(asked, CDP));
    assert!(first_requests > 0);
    assert_eq!(requests.sum::<usize>(), first_requests);
    // The ports are read at every poll.
    for asked in &asked {
        assert!(asked_for(asked, "1.3.6.1.2.1.2.2") >= 10);
    }

    let reports = devices.reports.lock();
    assert_eq!(reports.len(), 100);
    for (at, report) in reports.iter().enumerate() {
        let ping = &report["pingResponse"];
        assert_eq!(ping["isOnline"], json!(true), "{report}");
        assert_eq!(ping["avgRttMs"].as_f64(), Some(0.5), "{report}");
        assert_eq!(ping["packetLossPercent"].as_f64(), Some(0.0), "{report}");
        let snmp = &report["snmpResponse"];
        assert_eq!(snmp["interfaces"][0]["name"], json!("ge-0/0/1"), "{report}");
        for table in ["lldpNeighbors", "cdpNeighbors"] {
            let sent = snmp[table].as_array().map(Vec::len);
            assert_eq!(sent, (at < 10).then_some(1), "{table} in {report}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn neighbours_that_did_not_reach_oneuptime_are_read_again() -> TestResult {
    let programs = tempfile::tempdir()?;
    let agents = switches(2).await?;
    let devices = Devices::of("not-reported", &agents);
    let probe = probe_of(devices.routes(), programs.path()).await?;
    let sent = || -> Vec<bool> {
        let reports = std::mem::take(&mut *devices.reports.lock());
        let sent = |report: &Value| report["snmpResponse"]["lldpNeighbors"].is_array();
        reports.iter().map(sent).collect()
    };
    devices.is_busy.store(true, Ordering::SeqCst);
    probe.poll_and_execute_network_devices_once().await?;
    devices.is_busy.store(false, Ordering::SeqCst);
    probe.poll_and_execute_network_devices_once().await?;
    assert_eq!(sent(), [true, true]);
    probe.poll_and_execute_network_devices_once().await?;
    assert_eq!(sent(), [false, false]);
    Ok(())
}
