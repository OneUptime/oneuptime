//! What somebody waits for at a page runs at once, whatever others asked for before
//! (`FetchMonitorTest.test.ts`, `FetchDiagnostics.test.ts`).

use super::device_polls::{host_of, Names};
use super::*;

/// A OneUptime at which people ask for tests of monitors and for diagnostics of devices. It hands
/// each out once, and its hints say whether one waits.
#[derive(Clone, Default)]
struct Desk {
    tests: Arc<Mutex<Vec<Value>>>,
    diagnostics: Arc<Mutex<Vec<Value>>>,
    /// How many tests it was asked for, each time.
    tests_asked_for: Arc<Mutex<Vec<u64>>>,
    /// The id of each that was answered, and the answer.
    answers: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Desk {
    fn ask_for_tests(&self, tests: impl IntoIterator<Item = Value>) {
        self.tests.lock().extend(tests);
    }

    fn hand_out_tests(&self, limit: u64) -> Value {
        self.tests_asked_for.lock().push(limit);
        let mut tests = self.tests.lock();
        let count = usize::try_from(limit).unwrap_or(usize::MAX);
        let count = tests.len().min(count);
        json!({ "data": tests.drain(..count).collect::<Vec<Value>>() })
    }

    fn answered(&self) -> Vec<String> {
        let answers = self.answers.lock();
        answers.iter().map(|(id, _)| id.clone()).collect()
    }

    fn answers_to(&self, id: &str) -> Vec<Value> {
        let answers = self.answers.lock();
        let answers = answers.iter().filter(|(answered, _)| answered == id);
        answers.map(|(_, answer)| answer.clone()).collect()
    }

    fn routes(&self) -> Router {
        Router::new()
            .route(
                "/probe-ingest/monitor-test/list",
                post(
                    |State(desk): State<Desk>, Json(body): Json<Value>| async move {
                        Json(desk.hand_out_tests(body["limit"].as_u64().unwrap_or(0)))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
                post(
                    |State(desk): State<Desk>, Path(id): Path<String>, Json(body): Json<Value>| async move {
                        let answer = body["probeMonitorResponse"].clone();
                        desk.answers.lock().push((id, answer));
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/network-device-diagnostic/list",
                post(|State(desk): State<Desk>| async move {
                    let diagnostics = std::mem::take(&mut *desk.diagnostics.lock());
                    Json(json!({ "diagnostics": diagnostics }))
                }),
            )
            .route(
                "/probe-ingest/probe/network-device-diagnostic/response/ingest",
                post(
                    |State(desk): State<Desk>, Json(body): Json<Value>| async move {
                        let id = body["networkDeviceDiagnosticId"].as_str();
                        let id = id.unwrap_or_default().to_string();
                        desk.answers.lock().push((id, body));
                        Json(json!({ "ok": true }))
                    },
                ),
            )
            .route(
                "/probe-ingest/probe/pending-work",
                post(|State(desk): State<Desk>| async move { Json(desk.hints()) }),
            )
            .with_state(self.clone())
    }

    fn hints(&self) -> Value {
        json!({
            "pendingWork": {
                "monitorTests": !self.tests.lock().is_empty(),
                "networkDeviceDiagnostics": !self.diagnostics.lock().is_empty(),
            },
            "pendingWorkRefreshInMs": 5000,
        })
    }
}

/// The probe of the OneUptime at `app`, set up with `env`. After its first look for work it looks
/// again only when it is told that there is some.
async fn probe_of(
    app: Router,
    env: &[(&str, &str)],
    names: &Names,
) -> Result<ProbeDaemon, Box<dyn std::error::Error>> {
    let config = daemon_config(&format!("http://{}", serve(app).await?), env)?;
    let executor = MonitorExecutor::from_config(&config)
        .with_ssrf_policy(crate::test_support::loopback_ssrf_policy())
        .with_host_resolver(names.clone());
    let seldom = Duration::from_secs(3600);
    let mut probe = ProbeDaemon::new(config)?
        .with_executor(executor)
        .with_intervals(seldom, seldom);
    probe.auxiliary_fast_interval = seldom;
    Ok(probe)
}

/// A test of a monitor that asks the device `id`, by whose name it is known. It ends with the
/// lookup of that name.
fn device_test(id: &str) -> Value {
    json!({
        "_id": id,
        "projectId": "proj-1",
        "monitorType": "SNMP",
        "monitorSteps": { "monitorStepsInstanceArray": [{
            "id": "step-0",
            "requestTimeoutInMs": 60_000,
            "retryCount": 0,
            "snmpMonitor": { "hostname": host_of(id) }
        }] }
    })
}

/// A test of a monitor of `monitor_type` whose steps run `scripts`.
fn script_test(id: &str, monitor_type: &str, scripts: &[&str]) -> Value {
    let step = |(at, script): (usize, &&str)| {
        json!({
            "id": format!("step-{at}"),
            "customCode": script,
            "browserTypes": ["Chromium"],
            "screenSizeTypes": ["Desktop"]
        })
    };
    let steps: Vec<Value> = scripts.iter().enumerate().map(step).collect();
    json!({
        "_id": id,
        "projectId": "proj-1",
        "monitorType": monitor_type,
        "monitorSteps": { "monitorStepsInstanceArray": steps }
    })
}

fn synthetic_test(id: &str) -> Value {
    script_test(id, "Synthetic Monitor", &["return 1;"])
}

/// Waits for what runs in `tasks` to end, for `patience` at most.
async fn all_ended(tasks: &mut JoinSet<()>, patience: Duration) -> bool {
    let ended = async { while tasks.join_next().await.is_some() {} };
    tokio::time::timeout(patience, ended).await.is_ok()
}

#[tokio::test]
async fn a_test_that_hangs_holds_up_no_other_test() -> TestResult {
    let names = Names::new();
    let desk = Desk::default();
    desk.ask_for_tests([device_test("slow-1"), device_test("quick-1")]);
    let probe = probe_of(desk.routes(), &[], &names).await?;
    let (runtime, shutdown) = runtime_and_shutdown();
    let wakeups = DaemonWakeups::default();
    let (wake, stop) = (Arc::clone(&wakeups.monitor_tests), shutdown.subscribe());
    let mut loops = JoinSet::new();
    loops.spawn(async move { probe.keep_monitor_tests_running(&wake, &stop).await });

    // The one that was handed out behind it is answered.
    wait_until(&|| names.times_asked("slow-1") == 1).await?;
    wait_until(&|| desk.answered() == ["quick-1"]).await?;
    assert_eq!(desk.answers_to("quick-1")[0]["isOnline"], false);
    // So is one that somebody asks for while it runs.
    desk.ask_for_tests([device_test("quick-2")]);
    wakeups.notify_features(&[ProbePendingWorkFeature::MonitorTests]);
    wait_until(&|| desk.answered() == ["quick-1", "quick-2"]).await?;
    assert_eq!(desk.tests_asked_for.lock().first(), Some(&100));

    // The probe that stops finishes the test that runs.
    shutdown.trigger(runtime.gate());
    assert!(!all_ended(&mut loops, Duration::from_millis(100)).await);
    names.let_go.add_permits(1);
    assert!(all_ended(&mut loops, Duration::from_secs(10)).await);
    assert_eq!(desk.answered(), ["quick-1", "quick-2", "slow-1"]);
    Ok(())
}

#[tokio::test]
async fn a_probe_runs_no_more_tests_at_once_than_it_has_room_for() -> TestResult {
    let names = Names::new();
    let desk = Desk::default();
    desk.ask_for_tests((1..=12).map(|at| device_test(&format!("slow-{at}"))));
    let one_check = [
        ("PROBE_MONITORING_WORKERS", "1"),
        ("PROBE_MONITOR_FETCH_LIMIT", "1"),
    ];
    let probe = probe_of(desk.routes(), &one_check, &names).await?;
    let mut tests = JoinSet::new();
    assert_eq!(probe.start_monitor_tests(&mut tests).await?, 10);
    // It asks for no test that it could not start.
    assert_eq!(probe.start_monitor_tests(&mut tests).await?, 0);
    assert_eq!(*desk.tests_asked_for.lock(), [10]);

    names.let_go.add_permits(1);
    assert!(tests.join_next().await.is_some());
    assert_eq!(probe.start_monitor_tests(&mut tests).await?, 1);
    assert_eq!(*desk.tests_asked_for.lock(), [10, 1]);
    names.let_go.add_permits(10);
    assert!(all_ended(&mut tests, Duration::from_secs(10)).await);
    assert_eq!(desk.answered().len(), 11);
    Ok(())
}

#[tokio::test]
async fn a_test_that_does_not_end_has_failed_and_says_why() -> TestResult {
    let desk = Desk::default();
    let waits = ["await sleep(60000);", "await sleep(60000);"];
    desk.ask_for_tests([
        synthetic_test("browser"),
        script_test("steps", "Custom JavaScript Code", &waits),
        device_test("slow-1"),
    ]);
    // Its runs end when they are let go, which nobody does here.
    let runner = HeldRunner::default().serve().await?;
    let env = [
        ("PROBE_BROWSER_RUNNER_URL", runner.as_str()),
        ("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS", "1000"),
    ];
    let probe = probe_of(desk.routes(), &env, &Names::new()).await?;
    let (logs, _guard) = capture_logs();
    let ran = probe.poll_and_execute_monitor_tests_once();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(20), ran).await??,
        3
    );

    let why = "The test did not end within 1 second, the time that the probe gives it.";
    let browser = &desk.answers_to("browser")[0];
    assert_eq!(browser["isOnline"], false, "{browser}");
    assert_eq!(browser["failureCause"], why);
    assert_eq!(browser["syntheticMonitorResponse"][0]["scriptError"], why);
    // No later check makes up for a step that was not reached: it says so, too.
    let steps = desk.answers_to("steps");
    assert_eq!(steps.len(), 2, "{steps:?}");
    for step in &steps {
        assert_eq!(step["isOnline"], false, "{step}");
        assert_eq!(step["failureCause"], why);
        assert_eq!(step["customCodeMonitorResponse"]["scriptError"], why);
    }
    // A check that looks at the time says what it waited for.
    let device = &desk.answers_to("slow-1")[0];
    assert_eq!(device["isOnline"], false, "{device}");
    assert_eq!(device["isTimeout"], true, "{device}");
    let cause = device["failureCause"].as_str().unwrap_or_default();
    assert!(cause.contains(&host_of("slow-1")), "{device}");
    // Whoever tests a monitor reads it at the page. The probe's settings are not theirs.
    assert_eq!(logs.count("PROBE_MONITOR_CHECK_TIMEOUT_IN_MS"), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_test_that_finds_no_browser_free_says_so() -> TestResult {
    let probe = ProbeDaemon::new(daemon_config("http://127.0.0.1:1", &[])?)?;
    let lane = Arc::clone(&probe.synthetic_lane);
    let checks: Vec<_> = (0..lane.capacity()).map(|_| lane.try_reserve()).collect();
    let started = tokio::time::Instant::now();
    let results = probe
        .results_of_test(&synthetic_test("script"), "probe-1")
        .await;
    assert_eq!(started.elapsed().as_secs(), 60);
    let results = json!(results);
    let why = "The probe's browsers were busy with other checks for a minute, so the test did not \
               run. Test again later, or pick another probe.";
    assert_eq!(results.as_array().map(Vec::len), Some(1));
    assert_eq!(results[0]["monitorStepId"]["value"], "step-0", "{results}");
    assert_eq!(results[0]["isOnline"], false);
    assert_eq!(results[0]["failureCause"], why);
    let run = &results[0]["syntheticMonitorResponse"][0];
    assert_eq!(run["scriptError"], why);
    drop(checks);
    assert_eq!(lane.running(), 0);
    Ok(())
}

#[tokio::test]
async fn whoever_tests_a_monitor_on_a_probe_that_is_offline_is_told() -> TestResult {
    let config = daemon_config("http://127.0.0.1:1", &[])?;
    let probe = ProbeDaemon::new(config.clone())?.with_executor(
        MonitorExecutor::from_config(&config)
            .with_host_resolver(Names::new())
            // None of the sites that it asks whether it is online answers.
            .with_online_check(OnlineCheck::asking(Vec::new())),
    );
    let test = device_test("quick-1");
    let results = json!(probe.results_of_test(&test, "probe-1").await);
    let why = "This probe cannot reach the internet at the moment, so it could not check this. \
               Pick another probe, then test again.";
    assert_eq!(results.as_array().map(Vec::len), Some(1));
    assert_eq!(results[0]["isOnline"], false);
    assert_eq!(results[0]["failureCause"], why);
    // A check of the same monitor says nothing then.
    let limit = CheckLimit::starting_now(Duration::from_secs(10));
    let checked = probe
        .executor
        .execute_monitor_within(Some(limit), &test, "probe-1")
        .await;
    assert!(checked.is_empty(), "{checked:?}");
    Ok(())
}

#[tokio::test]
async fn a_walk_holds_up_neither_the_next_ping_nor_the_notice_of_new_work() -> TestResult {
    let names = Names::new();
    let desk = Desk::default();
    let diagnostic = |id: &str, of_type: &str| {
        json!({
            "id": id,
            "hostname": host_of(id),
            "diagnosticType": of_type,
            "timeoutInMs": 60_000,
            "snmpMonitor": { "timeout": 60_000, "retries": 0 },
            "snmpWalk": {
                "rootOid": "1.3.6.1.2.1.1",
                "maxOids": 10,
                "timeBudgetInMs": 45_000,
                "requestTimeoutInMs": 1000,
                "maxRepetitions": 5,
                "pauseBetweenRequestsInMs": 0
            }
        })
    };
    let probe = probe_of(desk.routes(), &[], &names).await?;
    // Nobody waits for anything yet.
    probe
        .pending_work
        .update_from_alive_response(&desk.hints(), now_epoch_ms());
    desk.diagnostics
        .lock()
        .push(diagnostic("slow-1", "SNMP Walk"));
    let (runtime, shutdown) = runtime_and_shutdown();
    let wakeups = DaemonWakeups::default();
    let (wake, stop) = (Arc::clone(&wakeups.diagnostics), shutdown.subscribe());
    let running = probe.clone();
    let mut loops = JoinSet::new();
    loops.spawn(async move { running.keep_diagnostics_running(&wake, &stop).await });
    wait_until(&|| names.times_asked("slow-1") == 1).await?;

    // The probe notices while the walk runs that somebody asks for a ping, and answers it.
    desk.diagnostics.lock().push(diagnostic("quick-1", "Ping"));
    let noticed = probe.run_fast_auxiliary_tick(&wakeups);
    tokio::time::timeout(Duration::from_secs(10), noticed).await?;
    wait_until(&|| desk.answered() == ["quick-1"]).await?;
    assert_eq!(desk.answers_to("quick-1")[0]["status"], "Failed");

    shutdown.trigger(runtime.gate());
    assert!(!all_ended(&mut loops, Duration::from_millis(100)).await);
    names.let_go.add_permits(1);
    assert!(all_ended(&mut loops, Duration::from_secs(10)).await);
    assert_eq!(desk.answered(), ["quick-1", "slow-1"]);
    Ok(())
}
