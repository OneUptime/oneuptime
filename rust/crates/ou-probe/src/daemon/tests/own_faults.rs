//! An error in the probe's own code, such as on an answer that is damaged, fails the check, the
//! test, the poll or the diagnostic it is in, and ends nothing else. What people read says whose
//! answer could not be read. The probe's log says why.

use super::*;
use crate::daemon::runtime::until_shutdown_or_lost_loop;
use crate::monitors::sql::fakes::{self, script, Answer, FakeColumn, FakeServer};
use crate::test_support::{loopback_ssrf_policy, PanickingResolver};
use axum::routing::MethodRouter;
use ou_runtime::app_metrics::probe;
use ou_runtime::faults::{essential, keep_running_as, stop_on_panic};

const CHECK_NOT_READ: &str = "The probe could not read the answer to this check.";

/// What OneUptime was told: what each report is about, and its body.
pub(super) type Told = Arc<Mutex<Vec<(&'static str, Value)>>>;

fn told_of(told: &Told, what: &str) -> Vec<Value> {
    let told = told.lock();
    let about = told.iter().filter(|(about, _)| *about == what);
    about.map(|(_, body)| body.clone()).collect()
}

/// What OneUptime was told of the steps of its checks, in the order of their names.
fn checks_told(told: &Told) -> Vec<Said> {
    let mut checks: Vec<Said> = told_of(told, "checks")
        .iter()
        .flat_map(|batch| batch["probeMonitorResponses"].as_array().cloned())
        .flatten()
        .map(|result| read_result(&result))
        .collect();
    checks.sort_by(|one, other| one.0.cmp(&other.0));
    checks
}

/// A route that answers with `work`, whenever it is asked.
pub(super) fn hands_out(work: Value) -> MethodRouter<Told> {
    post(move || async move { Json(work) })
}

/// A route that keeps what it is told about `what`.
pub(super) fn is_told(what: &'static str) -> MethodRouter<Told> {
    post(
        move |State(told): State<Told>, Json(body): Json<Value>| async move {
            told.lock().push((what, body));
            Json(json!({ "ok": true }))
        },
    )
}

/// A OneUptime that hands out, whenever it is asked, work for `panics.example.com`, whose
/// lookup panics, and for `works.example.com`, which answers at `port`.
async fn oneuptime_with_work(port: u16) -> Result<(String, Told), Box<dyn std::error::Error>> {
    // Each host is a step of the check.
    let check_of = move |id: &str, hosts: &[&str]| {
        let step = |(at, host): (usize, &&str)| {
            json!({
                "id": format!("step-{at}"),
                "monitorDestination": { "_type": "Hostname", "value": host },
                "monitorDestinationPort": { "_type": "Port", "value": port }
            })
        };
        let steps: Vec<Value> = hosts.iter().enumerate().map(step).collect();
        json!({
            "_id": id,
            "projectId": "proj-1",
            "monitorType": "Port",
            "monitorSteps": { "monitorStepsInstanceArray": steps }
        })
    };
    let both = move |prefix: &str| {
        let panics = ["panics.example.com", "works.example.com"];
        json!([
            check_of(&format!("{prefix}-panics"), &panics),
            check_of(&format!("{prefix}-works"), &["works.example.com"]),
        ])
    };
    let told = Told::default();
    let app = Router::new()
        .route("/probe-ingest/monitor/list", hands_out(both("mon")))
        .route("/probe-ingest/monitor-test/list", hands_out(both("test")))
        .route(
            "/probe-ingest/probe/network-device/list",
            hands_out(json!({
                "devices": [{
                    "networkDeviceId": "device-1",
                    "hostname": "panics.example.com",
                    "pollMode": "ping"
                }],
                "isFullBatch": false
            })),
        )
        .route(
            "/probe-ingest/probe/network-device-diagnostic/list",
            hands_out(json!({
                "diagnostics": [{
                    "id": "diagnostic-1",
                    "hostname": "panics.example.com",
                    "diagnosticType": "Ping"
                }]
            })),
        )
        .route(
            "/probe-ingest/probe/response/ingest-batch",
            is_told("checks"),
        )
        .route(
            "/probe-ingest/probe/response/monitor-test-ingest/{test_id}",
            is_told("test"),
        )
        .route(
            "/probe-ingest/probe/network-device/response/ingest-batch",
            is_told("device"),
        )
        .route(
            "/probe-ingest/probe/network-device-diagnostic/response/ingest",
            is_told("diagnostic"),
        )
        .with_state(Arc::clone(&told));
    Ok((format!("http://{}", serve(app).await?), told))
}

/// What a check's result says: the monitor and its step, `isOnline` and `failureCause`.
type Said = (String, Value, Value);

fn read_result(result: &Value) -> Said {
    let id = |key: &str| result[key]["value"].as_str().unwrap_or_default();
    (
        format!("{} {}", id("monitorId"), id("monitorStepId")),
        result["isOnline"].clone(),
        result["failureCause"].clone(),
    )
}

/// What is said of the monitors `prefix`-panics and `prefix`-works.
fn expected(prefix: &str) -> [Said; 3] {
    let online = |step: &str| (format!("{prefix}-{step}"), json!(true), json!(""));
    let panicked = format!("{prefix}-panics step-0");
    [
        (panicked, json!(false), json!(CHECK_NOT_READ)),
        online("panics step-1"),
        online("works step-0"),
    ]
}

#[tokio::test]
async fn an_error_in_the_code_of_one_check_fails_it_and_ends_nothing_else() -> TestResult {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let (base, told) = oneuptime_with_work(listener.local_addr()?.port()).await?;
    let flush_at_once = [("PROBE_NETWORK_DEVICE_INGEST_FLUSH_INTERVAL_MS", "0")];
    let cfg = daemon_config(&base, &flush_at_once)?;
    let daemon = ProbeDaemon::new(cfg.clone())?.with_executor(
        MonitorExecutor::from_config(&cfg)
            .with_ssrf_policy(loopback_ssrf_policy())
            .with_host_resolver(PanickingResolver),
    );
    let (logs, _guard) = capture_logs();

    // Each monitor is checked again when it is handed out again.
    for _ in 0..2 {
        assert_eq!(daemon.poll_and_execute_monitors_once().await?.0, 2);
    }
    daemon.batcher().flush().await;
    let twice: Vec<Said> = expected("mon")
        .into_iter()
        .flat_map(|said| [said.clone(), said])
        .collect();
    assert_eq!(checks_told(&told), twice);
    let failed = [("monitor.type", "Port"), ("outcome", "error")];
    assert_eq!(probe::MONITOR_CHECK_COUNT.sum_of(&failed), 2.0);
    assert_eq!(
        daemon.lightweight_sem.available_permits(),
        cfg.max_concurrent_monitor_checks()
    );
    let said = "Monitor mon-panics (Port), step step-0: an error in OneUptime's code: index out \
                of bounds";
    assert_eq!(logs.count(said), 2);

    // The test of a monitor is answered.
    assert_eq!(daemon.poll_and_execute_monitor_tests_once().await?, 2);
    let mut tests: Vec<Said> = told_of(&told, "test")
        .iter()
        .map(|body| read_result(&body["probeMonitorResponse"]))
        .collect();
    tests.sort_by(|one, other| one.0.cmp(&other.0));
    assert_eq!(tests, expected("test"));

    // A device is reported too, and gives its place back.
    assert_eq!(daemon.poll_and_execute_network_devices_once().await?, 1);
    daemon.network_device_batcher.flush().await;
    let not_read = "The probe could not read what this device answered. The probe's log says why.";
    let polls = told_of(&told, "device");
    let polled = &polls[0]["responses"][0];
    assert_eq!(polled["networkDeviceId"], "device-1", "{polls:?}");
    assert_eq!(polled["isOnline"], false);
    assert_eq!(polled["pingResponse"]["failureCause"], not_read);
    let failed = [("poll_mode", "ping"), ("outcome", "error")];
    assert_eq!(probe::NETWORK_DEVICE_POLL_COUNT.sum_of(&failed), 1.0);
    assert_eq!(
        probe::NETWORK_DEVICE_POLL_SLOTS_IN_USE.read_now(),
        vec![(0.0, Vec::new())]
    );

    // A diagnostic is answered.
    let ran = daemon.poll_and_execute_network_device_diagnostics_once();
    assert_eq!(ran.await?, 1);
    let diagnostics = told_of(&told, "diagnostic");
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0]["networkDeviceDiagnosticId"], "diagnostic-1");
    assert_eq!(diagnostics[0]["status"], "Failed");
    assert_eq!(diagnostics[0]["statusMessage"], not_read);
    Ok(())
}

/// An SQL Query monitor of the database `server`.
fn sql_check(id: &str, engine: &str, server: &FakeServer) -> Value {
    json!({
        "_id": id,
        "projectId": "proj-1",
        "monitorType": "SQL Query",
        "monitorSteps": { "monitorStepsInstanceArray": [{
            "id": "step-0",
            "retryCount": 1,
            "sqlMonitor": {
                "databaseType": engine,
                "host": server.addr.ip().to_string(),
                "port": server.addr.port(),
                "databaseName": "app",
                "username": "monitor",
                "query": "SELECT 42 AS value"
            }
        }] }
    })
}

#[tokio::test]
async fn an_answer_that_a_database_driver_cannot_read_fails_that_check_alone() -> TestResult {
    // As `oneuptime probe` starts.
    stop_on_panic();
    keep_running_as("probe");
    let of_text = FakeColumn::pg("value", 25);
    let row = Answer::Rows(vec![of_text.clone()], vec![vec![Some(b"42".to_vec())]]);
    let healthy = fakes::postgres(script(vec![("FETCH", row)])).await?;
    // Two answers that a driver cannot read, by a server whose rows it reads otherwise.
    let no_value = Answer::Rows(vec![of_text.clone()], vec![Vec::new()]);
    let postgres = fakes::postgres(script(vec![("FETCH", Answer::Unreadable(of_text))])).await?;
    let another = fakes::postgres(script(vec![("FETCH", no_value)])).await?;
    let of_text = FakeColumn::mysql("value", 0xfd, 0, 0x21);
    let mysql = fakes::mysql(script(vec![("SELECT 42", Answer::Unreadable(of_text))])).await?;
    let told = Told::default();
    let app = Router::new()
        .route(
            "/probe-ingest/monitor/list",
            hands_out(json!([
                sql_check("mon-healthy", "PostgreSQL", &healthy),
                sql_check("mon-mysql", "MySQL", &mysql),
                sql_check("mon-postgres", "PostgreSQL", &postgres),
                sql_check("mon-postgres-2", "PostgreSQL", &another),
            ])),
        )
        .route(
            "/probe-ingest/probe/response/ingest-batch",
            is_told("checks"),
        )
        .with_state(Arc::clone(&told));
    let cfg = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
    let daemon = ProbeDaemon::new(cfg.clone())?
        .with_executor(MonitorExecutor::from_config(&cfg).with_ssrf_policy(loopback_ssrf_policy()));
    let (logs, _guard) = capture_logs();

    assert_eq!(daemon.poll_and_execute_monitors_once().await?.0, 4);
    daemon.batcher().flush().await;
    let words = "The database server sent an answer that the probe could not read.";
    let failed = |id: &str| (format!("{id} step-0"), json!(false), json!(words));
    let healthy = ("mon-healthy step-0".to_string(), json!(true), json!(""));
    let broken = ["mon-mysql", "mon-postgres", "mon-postgres-2"];
    let mut expected = vec![healthy];
    expected.extend(broken.map(failed));
    assert_eq!(checks_told(&told), expected);
    // It is tried again as any failed query is, and each try says why it failed.
    let batches = told_of(&told, "checks");
    let results = batches
        .iter()
        .filter_map(|batch| batch["probeMonitorResponses"].as_array())
        .flatten()
        .filter(|result| result["isOnline"] == false);
    for result in results {
        assert_eq!(result["totalAttempts"], 2, "{result}");
        for attempt in [0, 1] {
            assert_eq!(result["probeAttempts"][attempt]["failureCause"], words);
        }
        assert_eq!(result["sqlQueryMonitorResponse"]["queryError"], words);
        // Nothing of the code is told.
        let told = result.to_string();
        assert!(!told.contains(".rs") && !told.contains("panic"), "{told}");
    }
    // The log names each monitor, and the place in the code.
    for id in broken {
        let line = format!("Monitor {id} (SQL Query), step step-0: an error in OneUptime's code");
        assert_eq!(logs.count(&line), 2, "{logs:?}");
    }
    assert_eq!(logs.count(".rs:"), 6, "{logs:?}");
    // The connection such an answer came on is not used again, for a rollback either.
    for (server, last) in [
        (&mysql, "SELECT 42"),
        (&postgres, "FETCH"),
        (&another, "FETCH"),
    ] {
        let statements = server.statements();
        let is_last = statements.last().is_some_and(|said| said.contains(last));
        assert!(is_last, "{statements:?}");
    }
    Ok(())
}

#[tokio::test]
async fn a_loop_that_an_error_in_its_code_ended_stops_the_probe() -> TestResult {
    let (state, shutdown) = runtime_and_shutdown();
    let mut loops: JoinSet<()> = JoinSet::new();
    // A task that is done, and a loop that runs on.
    loops.spawn(async {});
    loops.spawn(shutdown.subscribe().wait());
    let goes_on = until_shutdown_or_lost_loop(&mut loops, shutdown.subscribe());
    let ended = tokio::time::timeout(Duration::from_millis(100), goes_on).await;
    assert!(ended.is_err(), "{ended:?}");

    loops.spawn(async { std::panic::resume_unwind(Box::new("index out of bounds")) });
    let ended = until_shutdown_or_lost_loop(&mut loops, shutdown.subscribe()).await;
    assert_eq!(
        ended.err().as_deref(),
        Some(
            "The probe cannot go on without a task that was ended by an error in OneUptime's \
             code: index out of bounds"
        )
    );

    shutdown.trigger(state.gate());
    let ended = until_shutdown_or_lost_loop(&mut loops, shutdown.subscribe()).await;
    assert_eq!(ended, Ok(()));

    // The end of another task that the probe cannot do without stops it too.
    let (_, shutdown) = runtime_and_shutdown();
    let report = tokio::spawn(essential("The report of the checks", async {
        std::panic::resume_unwind(Box::new("no such field"))
    }));
    assert!(report.await.is_err_and(|error| error.is_panic()));
    let ended = until_shutdown_or_lost_loop(&mut JoinSet::new(), shutdown.subscribe()).await;
    let why = ended.err().ok_or("the probe goes on")?;
    let reason = "The report of the checks ended on an error in OneUptime's code";
    assert!(why.starts_with(reason), "{why}");
    Ok(())
}
