//! A network device that answers slowly takes one place among the polls and holds up nothing else
//! (`FetchListKeepsUp.test.ts`).

use super::*;
use crate::monitors::network::HostResolver;
use crate::monitors::snmp::{SnmpValue, SnmpVarbind};
use crate::test_support::{loopback_ssrf_policy, spawn_mock_snmp_walk_agent};
use std::collections::VecDeque;
use std::net::SocketAddr;

/// The names of the devices, which nobody knows. The lookup of a slow one ends when the test lets
/// it.
#[derive(Debug, Clone)]
pub(super) struct Names {
    asked: Arc<Mutex<Vec<String>>>,
    /// The lookups that run now, and the most that ran at once.
    running: Arc<Mutex<(usize, usize)>>,
    pub(super) let_go: Arc<Semaphore>,
}

impl Names {
    pub(super) fn new() -> Self {
        Self {
            asked: Arc::default(),
            running: Arc::default(),
            let_go: Arc::new(Semaphore::new(0)),
        }
    }

    fn asked(&self) -> usize {
        self.asked.lock().len()
    }

    pub(super) fn times_asked(&self, device: &str) -> usize {
        let host = host_of(device);
        self.asked
            .lock()
            .iter()
            .filter(|name| **name == host)
            .count()
    }

    /// The most polls that ran at once.
    fn most_at_once(&self) -> usize {
        self.running.lock().1
    }
}

#[async_trait::async_trait]
impl HostResolver for Names {
    async fn lookup(&self, host: &str, _port: u16) -> std::io::Result<Vec<SocketAddr>> {
        self.asked.lock().push(host.to_string());
        {
            let mut running = self.running.lock();
            running.0 += 1;
            running.1 = running.1.max(running.0);
        }
        if host.starts_with("slow") {
            if let Ok(permit) = self.let_go.acquire().await {
                permit.forget();
            }
        }
        self.running.lock().0 -= 1;
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "no such host",
        ))
    }
}

/// Gives each name this machine's own address, which the probe does not ping unless it is let to: a
/// poll ends with its one lookup, and the device is reported offline.
#[derive(Debug)]
struct NotToBePinged(Names);

#[async_trait::async_trait]
impl HostResolver for NotToBePinged {
    async fn lookup(&self, host: &str, port: u16) -> std::io::Result<Vec<SocketAddr>> {
        let _ = self.0.lookup(host, port).await;
        Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
    }
}

pub(super) fn host_of(device: &str) -> String {
    format!("{device}.example.com")
}

fn devices(kind: &str, count: usize) -> Vec<String> {
    (1..=count).map(|at| format!("{kind}-{at}")).collect()
}

/// A OneUptime that hands out the devices that are due as the server's claim does: each once, and
/// as many as it is asked for at most.
#[derive(Clone, Default)]
struct Fleet {
    due: Arc<Mutex<VecDeque<String>>>,
    asked_for: Arc<Mutex<Vec<u64>>>,
    reports: Arc<Mutex<Vec<Value>>>,
    /// Where the devices are read over SNMP. They are only pinged without it.
    agent_port: Option<u16>,
    /// An older one hands out all that is due, and does not say whether more is.
    is_older: bool,
}

impl Fleet {
    fn with_due(devices: impl IntoIterator<Item = String>) -> Self {
        let fleet = Self::default();
        fleet.make_due(devices);
        fleet
    }

    fn make_due(&self, devices: impl IntoIterator<Item = String>) {
        self.due.lock().extend(devices);
    }

    fn hand_out(&self, limit: u64) -> Value {
        self.asked_for.lock().push(limit);
        let mut due = self.due.lock();
        let asked_for = usize::try_from(limit).unwrap_or(usize::MAX);
        let count = if self.is_older {
            due.len()
        } else {
            due.len().min(asked_for)
        };
        let devices: Vec<Value> = due
            .drain(..count)
            .map(|id| {
                json!({
                    "networkDeviceId": id,
                    "hostname": host_of(&id),
                    "pollMode": if self.agent_port.is_some() { "snmp" } else { "ping" },
                    "snmpMonitor": {
                        "snmpVersion": "2c", "communityString": "public",
                        "port": self.agent_port, "timeout": 60_000, "retries": 0
                    }
                })
            })
            .collect();
        let mut answer = json!({ "devices": devices });
        if !self.is_older {
            answer["isFullBatch"] = json!(count == asked_for);
        }
        answer
    }

    fn reported(&self) -> Vec<String> {
        let reports = self.reports.lock();
        let ids = reports
            .iter()
            .filter_map(|it| it["networkDeviceId"].as_str());
        sorted(ids.map(str::to_string).collect())
    }

    fn report_of(&self, device: &str) -> Value {
        let reports = self.reports.lock();
        let report = reports.iter().find(|it| it["networkDeviceId"] == device);
        report.cloned().unwrap_or_default()
    }

    fn routes(&self) -> Router {
        Router::new()
            .route(
                "/probe-ingest/probe/network-device/list",
                post(
                    |State(fleet): State<Fleet>, Json(body): Json<Value>| async move {
                        Json(fleet.hand_out(body["limit"].as_u64().unwrap_or(0)))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/network-device/response/ingest-batch",
                post(
                    |State(fleet): State<Fleet>, Json(body): Json<Value>| async move {
                        let reports = body["responses"].as_array().cloned();
                        fleet.reports.lock().extend(reports.unwrap_or_default());
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .with_state(self.clone())
    }
}

/// The probe of the OneUptime at `app`, which polls 25 devices at once.
async fn probe_of(app: Router, names: &Names) -> Result<ProbeDaemon, Box<dyn std::error::Error>> {
    probe_with(app, names, "25", SsrfPolicy::default()).await
}

/// The same with `places` for the polls, which reaches what `policy` lets it.
async fn probe_with(
    app: Router,
    names: &Names,
    places: &str,
    policy: SsrfPolicy,
) -> Result<ProbeDaemon, Box<dyn std::error::Error>> {
    let env = [
        ("PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS", "0"),
        ("PROBE_NETWORK_DEVICE_POLL_CONCURRENCY", places),
    ];
    let cfg = daemon_config(&format!("http://{}", serve(app).await?), &env)?;
    let executor = MonitorExecutor::from_config(&cfg)
        .with_ssrf_policy(policy)
        .with_host_resolver(NotToBePinged(names.clone()));
    Ok(ProbeDaemon::new(cfg)?.with_executor(executor))
}

fn sorted(mut devices: Vec<String>) -> Vec<String> {
    devices.sort();
    devices
}

#[tokio::test]
async fn a_slow_device_holds_up_neither_the_others_nor_the_next_round() -> TestResult {
    let names = Names::new();
    let quick = || devices("quick", 39);
    let slow = || devices("slow", 1);
    let fleet = Fleet::with_due(slow().into_iter().chain(quick()));
    let probe = probe_of(fleet.routes(), &names).await?;
    let shutdown = ShutdownController::new();
    let signal = shutdown.subscribe();
    let mut polls = JoinSet::new();

    let started = probe.start_device_polls(&mut polls, &signal).await?;
    assert_eq!(started, 40);
    assert_eq!(fleet.asked_for.lock().first(), Some(&25));
    wait_until(&|| fleet.reported().len() == 39).await?;
    assert_eq!(fleet.reported(), sorted(quick()));
    let places = &probe.device_poll_places;
    wait_until(&|| places.in_use() == 1).await?;
    assert!(!places.is_saturated());

    // The next minute all of them are due again. The poll of the slow one still runs, and a
    // second one beside it would take one more place.
    fleet.make_due(slow().into_iter().chain(quick()));
    let started = probe.start_device_polls(&mut polls, &signal).await?;
    assert_eq!(started, 39);
    wait_until(&|| fleet.reported().len() == 78).await?;
    assert_eq!(names.times_asked("slow-1"), 1);
    wait_until(&|| places.in_use() == 1).await?;

    // Once it has ended, the slow one is reported, and polled again when it is due.
    names.let_go.add_permits(2);
    while polls.join_next().await.is_some() {}
    assert!(fleet.reported().contains(&"slow-1".to_string()));
    fleet.make_due(slow());
    assert_eq!(probe.poll_and_execute_network_devices_once().await?, 1);
    assert_eq!(names.times_asked("slow-1"), 2);
    assert_eq!(places.in_use(), 0);
    Ok(())
}

/// The lookup of its name takes long. It answers once it is asked, so it is not offline.
#[tokio::test]
async fn a_poll_that_takes_very_long_gives_its_place_away_and_is_reported_when_it_ends(
) -> TestResult {
    let (agent, serving, stop) = spawn_mock_snmp_walk_agent(vec![SnmpVarbind {
        oid: "1.3.6.1.2.1.1.1.0".to_string(),
        value: SnmpValue::OctetString(b"Core router".to_vec()),
    }])
    .await?;
    let names = Names::new();
    let mut fleet = Fleet::with_due(["slow-1", "quick-1"].map(str::to_string));
    fleet.agent_port = Some(agent.port());
    let mut probe = probe_with(fleet.routes(), &names, "1", loopback_ssrf_policy()).await?;
    probe.network_device_poll_deadline = Duration::from_millis(50);
    let places = Arc::clone(&probe.device_poll_places);
    let round = tokio::spawn(async move { probe.poll_and_execute_network_devices_once().await });

    // The slow one has the only place first. The other gets it while the slow one is polled on.
    wait_until(&|| !fleet.reported().is_empty()).await?;
    assert_eq!(fleet.reported(), ["quick-1"]);
    wait_until(&|| places.in_use() == 0).await?;

    names.let_go.add_permits(1);
    let started = joined(round).await?;
    assert_eq!(started.map_err(|error| error.to_string())?, 2);
    let report = fleet.report_of("slow-1");
    assert_eq!(report["isOnline"], true, "{report}");
    assert_eq!(report["snmpResponse"]["isOnline"], true, "{report}");
    let _ = stop.send(());
    joined(serving).await?;
    Ok(())
}

#[tokio::test]
async fn as_many_devices_are_polled_at_once_as_there_are_places() -> TestResult {
    let names = Names::new();
    let fleet = Fleet::with_due(devices("slow", 60));
    let probe = probe_of(fleet.routes(), &names).await?;
    let places = Arc::clone(&probe.device_poll_places);
    let round = tokio::spawn(async move { probe.poll_and_execute_network_devices_once().await });
    wait_until(&|| names.asked() == 25).await?;
    wait_until(&|| places.is_saturated()).await?;
    assert_eq!(fleet.asked_for.lock().clone(), [25]);
    let check_in = places.status();
    assert_eq!(check_in["inUse"], 25);
    assert_eq!(check_in["waiting"], 1);
    assert_eq!(check_in["isFetching"], true);

    // Places that come free are taken while the other polls run on, however few they are.
    names.let_go.add_permits(5);
    wait_until(&|| names.asked() == 30).await?;
    names.let_go.add_permits(55);
    let started = joined(round).await?;
    assert_eq!(started.map_err(|error| error.to_string())?, 60);
    assert_eq!(names.most_at_once(), 25);
    assert_eq!(fleet.reported(), sorted(devices("slow", 60)));
    assert!(!places.is_saturated());
    Ok(())
}

#[tokio::test]
async fn an_older_oneuptime_that_hands_out_more_than_there_are_places_is_kept_up_with() -> TestResult
{
    let names = Names::new();
    let mut fleet = Fleet::with_due(devices("slow", 30));
    fleet.is_older = true;
    let probe = probe_of(fleet.routes(), &names).await?;
    let round = tokio::spawn(async move { probe.poll_and_execute_network_devices_once().await });
    wait_until(&|| names.asked() == 25).await?;
    names.let_go.add_permits(30);
    let started = joined(round).await?;
    assert_eq!(started.map_err(|error| error.to_string())?, 30);
    assert_eq!(names.most_at_once(), 25);
    assert_eq!(fleet.reported(), sorted(devices("slow", 30)));
    // A batch that filled its places is asked after once more.
    assert_eq!(fleet.asked_for.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn a_question_that_brings_no_devices_gives_its_places_back() -> TestResult {
    for (status, is_error) in [
        (StatusCode::INTERNAL_SERVER_ERROR, true),
        (StatusCode::TOO_MANY_REQUESTS, false),
    ] {
        let app = Router::new().route(
            "/probe-ingest/probe/network-device/list",
            post(move || async move { status }),
        );
        let probe = probe_of(app, &Names::new()).await?;
        let asked = probe.poll_and_execute_network_devices_once().await;
        assert_eq!(asked.is_err(), is_error, "{status}: {asked:?}");
        assert_eq!(probe.device_poll_places.status()["isFetching"], false);
        let room = probe.device_poll_places.begin_round().room().await?;
        assert_eq!(room.num_permits(), 25, "{status}");
    }
    Ok(())
}

/// A OneUptime that hands out one discovery scan each time it is asked, and answers the report of
/// one, which ends it, when the test lets it.
#[derive(Clone)]
struct Scans {
    /// The scans that ran each time it was asked for one.
    running: Arc<Mutex<Vec<Value>>>,
    let_go: Arc<Semaphore>,
}

impl Scans {
    fn routes(&self) -> Router {
        Router::new()
            .route(
                "/probe-ingest/probe/discovery-scan/list",
                post(
                    |State(scans): State<Scans>, Json(body): Json<Value>| async move {
                        let mut running = scans.running.lock();
                        running.push(body["excludeScanIds"].clone());
                        let id = format!("scan-{}", running.len());
                        // It fails as soon as it is read, and is then reported.
                        Json(json!({ "scans": [{ "_id": id, "cidr": "no range" }], "count": 1 }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/discovery-scan/result",
                post(|State(scans): State<Scans>| async move {
                    let _let_go = scans.let_go.acquire().await;
                    Json(json!({ "ok": true }))
                }),
            )
            .with_state(self.clone())
    }
}

#[tokio::test]
async fn a_discovery_scan_holds_up_neither_the_polls_nor_the_next_scan() -> TestResult {
    let names = Names::new();
    let fleet = Fleet::with_due(devices("quick", 1));
    let scans = Scans {
        running: Arc::default(),
        let_go: Arc::new(Semaphore::new(0)),
    };
    let probe = probe_of(fleet.routes().merge(scans.routes()), &names).await?;
    let (runtime, shutdown) = runtime_and_shutdown();
    let wakeups = DaemonWakeups::default();
    let (polling, scanning) = (probe.clone(), probe.clone());
    let (wake_polls, wake_scans) = (
        Arc::clone(&wakeups.network_devices),
        Arc::clone(&wakeups.discovery_scans),
    );
    let (stop_polls, stop_scans) = (shutdown.subscribe(), shutdown.subscribe());
    let mut loops = JoinSet::new();
    loops.spawn(async move {
        polling
            .keep_network_devices_polled(&wake_polls, &stop_polls)
            .await;
    });
    loops.spawn(async move {
        scanning
            .keep_discovery_scans_running(&wake_scans, &stop_scans)
            .await;
    });

    // Each round begins at once when OneUptime says that there is work.
    wakeups.notify_features(&[ProbePendingWorkFeature::DiscoveryScans]);
    wait_until(&|| scans.running.lock().len() == 1).await?;
    wakeups.notify_features(&[ProbePendingWorkFeature::NetworkDevices]);
    wait_until(&|| fleet.reported().len() == 1).await?;
    wakeups.notify_features(&[ProbePendingWorkFeature::DiscoveryScans]);
    wait_until(&|| scans.running.lock().len() == 2).await?;
    assert_eq!(scans.running.lock().clone(), [json!([]), json!(["scan-1"])]);

    // The scans that run are waited for when the probe stops.
    shutdown.trigger(runtime.gate());
    let ended = tokio::time::timeout(Duration::from_millis(100), async {
        while loops.join_next().await.is_some() {}
    });
    assert!(ended.await.is_err());
    scans.let_go.add_permits(1);
    let ended = tokio::time::timeout(Duration::from_secs(10), async {
        while loops.join_next().await.is_some() {}
    });
    ended.await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_probe_looks_for_devices_once_a_minute_at_a_moment_of_its_own() -> TestResult {
    let probe = ProbeDaemon::new(daemon_config("http://127.0.0.1:1", &[])?)?;
    let started = tokio::time::Instant::now();
    let mut minutes = probe.every_minute();
    let first = minutes.tick().await;
    let minute = Duration::from_secs(60);
    let after = first.duration_since(started);
    assert!((minute..=minute + minute / 4).contains(&after), "{after:?}");
    // A round that lasts longer than a minute moves no later one.
    tokio::time::sleep(minute + minute / 2).await;
    assert_eq!(minutes.tick().await, first + minute);
    assert_eq!(minutes.tick().await, first + minute * 2);
    Ok(())
}
