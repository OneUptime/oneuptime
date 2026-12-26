//! What the checks of a probe find while OneUptime restarts (#17769).

use super::*;

/// The daily check would find it again a day later only. The one of every second does so at once.
#[tokio::test]
async fn what_a_daily_check_finds_while_oneuptime_restarts_is_sent_when_it_is_back() -> TestResult {
    let intervals = [
        ("mon-daily", "0 0 * * *"),
        ("mon-each-second", "* * * * * *"),
    ];
    let monitors = intervals.map(|(id, interval)| {
        let mut monitor = manual_monitor("_id", json!(id));
        monitor["monitoringInterval"] = json!(interval);
        monitor
    });
    let is_away = Arc::new(AtomicBool::new(true));
    let taken = Arc::new(Mutex::new(Vec::new()));
    let (away, record) = (Arc::clone(&is_away), Arc::clone(&taken));
    let app = Router::new()
        .route(
            "/probe-ingest/monitor/list",
            post(move || async move { Json(json!(monitors)) }),
        )
        .route(
            "/probe-ingest/probe/response/ingest-batch",
            post(move |Json(body): Json<Value>| async move {
                if away.load(Ordering::SeqCst) {
                    return StatusCode::SERVICE_UNAVAILABLE;
                }
                let results = body["probeMonitorResponses"].as_array().cloned();
                record.lock().extend(results.unwrap_or_default());
                StatusCode::OK
            }),
        );
    let config = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
    let mut daemon = ProbeDaemon::new(config)?;
    let quick = BatcherConfig {
        base_retry_delay: Duration::from_millis(1),
        max_retry_delay: Duration::from_millis(50),
        ..BatcherConfig::from_probe_config(&daemon.config)
    };
    daemon.batcher = ProbeResponseBatcher::new(daemon.client.clone(), quick);
    let (logs, _guard) = capture_logs();
    let (claimed, _) = daemon.poll_and_execute_monitors_once().await?;
    assert_eq!(claimed, 2);
    assert_eq!(logs.count("failed to enqueue probe monitor response"), 0);
    wait_until(&|| daemon.batcher().dropped_count() == 1).await?;

    let back_at = Utc::now();
    is_away.store(false, Ordering::SeqCst);
    wait_until(&|| !taken.lock().is_empty()).await?;
    let taken = taken.lock().clone();
    assert_eq!(taken.len(), 1, "{taken:?}");
    assert_eq!(taken[0]["monitorId"]["value"], "mon-daily");
    let checked_at = taken[0]["monitoredAt"].as_str().unwrap_or_default();
    assert!(DateTime::parse_from_rfc3339(checked_at)? < back_at);
    Ok(())
}
