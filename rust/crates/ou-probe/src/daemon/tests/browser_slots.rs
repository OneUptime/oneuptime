//! The probe starts no more synthetic checks at once than its browser runner makes runs.

use super::*;

/// A browser runner that says it makes `at_once` runs at once. Each takes longer than the script
/// of the monitors may.
#[derive(Clone, Default)]
struct SmallRunner {
    at_once: Arc<AtomicUsize>,
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
}

impl SmallRunner {
    async fn serve(&self) -> Result<String, Box<dyn std::error::Error>> {
        let says = |State(runner): State<Self>| async move {
            Json(json!({ "concurrency": runner.at_once.load(Ordering::SeqCst) }))
        };
        let run = |State(runner): State<Self>| async move {
            let now = runner.running.fetch_add(1, Ordering::SeqCst) + 1;
            runner.most.fetch_max(now, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(120)).await;
            runner.running.fetch_sub(1, Ordering::SeqCst);
            Json(json!({ "result": "ok" }))
        };
        let app = Router::new()
            .route("/healthz", get(says))
            .route("/run", post(run))
            .with_state(self.clone());
        Ok(format!("http://{}", serve(app).await?))
    }
}

/// A daemon on `runner`, set to the four checks at once that are the default.
async fn daemon_on(
    runner: &SmallRunner,
    server: &SyntheticMonitorServer,
) -> Result<ProbeDaemon, Box<dyn std::error::Error>> {
    let config = daemon_config(
        &server.serve().await?,
        &[
            ("PROBE_BROWSER_RUNNER_URL", &runner.serve().await?),
            ("PROBE_SYNTHETIC_MONITOR_SCRIPT_TIMEOUT_IN_MS", "50"),
        ],
    )?;
    Ok(ProbeDaemon::new(config)?)
}

/// Issue #18336: all but the first waited for the runner for as long as a script may take, and were
/// then reported offline.
#[tokio::test]
async fn monitors_due_together_wait_for_a_runner_that_makes_one_run_at_a_time() -> TestResult {
    let runner = SmallRunner::default();
    runner.at_once.store(1, Ordering::SeqCst);
    let server = SyntheticMonitorServer::with_due(4, true);
    let daemon = daemon_on(&runner, &server).await?;
    daemon.executor.sync_browser_runner_concurrency().await;

    let mut checks = JoinSet::new();
    let (claimed, _) = daemon
        .claim_and_dispatch_monitors_once(&mut checks, None)
        .await?;
    assert_eq!(claimed, 4);
    // One slot, and four places behind it.
    assert_eq!(*server.synthetic_limits_sent.lock(), [5]);
    let diagnostics = daemon.diagnostics(Utc::now());
    assert_eq!(diagnostics["syntheticSlotsTotal"], json!(1));
    while checks.join_next().await.is_some() {}
    daemon.batcher.flush().await;

    let told = server.told.lock();
    let errors: Vec<&Value> = told
        .iter()
        .map(|result| &result["syntheticMonitorResponse"][0]["scriptError"])
        .collect();
    assert_eq!(errors, [&Value::Null; 4], "{told:?}");
    assert_eq!(runner.most.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn the_probe_follows_a_runner_that_is_started_again_with_other_memory() -> TestResult {
    let runner = SmallRunner::default();
    let server = SyntheticMonitorServer::with_due(0, true);
    let daemon = daemon_on(&runner, &server).await?;
    // It has not answered yet.
    assert_eq!(daemon.synthetic_lane.capacity(), 1);
    let mut checks = JoinSet::new();
    // At most the four that the probe is set to.
    for (at_once, slots) in [(2, 2), (8, 4), (1, 1)] {
        runner.at_once.store(at_once, Ordering::SeqCst);
        daemon.executor.sync_browser_runner_concurrency().await;
        daemon
            .claim_and_dispatch_monitors_once(&mut checks, None)
            .await?;
        assert_eq!(daemon.synthetic_lane.capacity(), slots);
    }
    Ok(())
}
