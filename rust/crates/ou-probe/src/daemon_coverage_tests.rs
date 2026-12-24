use super::*;
use crate::pending_work::ProbePendingWorkFeature;
use ou_config::EnvSource;
use ou_runtime::app_metrics::process;
use ou_runtime::{RuntimeState, ShutdownController};
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn daemon_covers_pending_work_refresh_slow_tick_and_diagnostics() -> TestResult {
    let pw_hits = Arc::new(AtomicUsize::new(0));
    let pw_c = Arc::clone(&pw_hits);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                break;
            };
            let pw = Arc::clone(&pw_c);
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first = req.lines().next().unwrap_or("");
                let (status, body) = if first.contains("/probe/pending-work") {
                    match pw.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            "200 OK",
                            json!({"pendingWork": {"vmware": true, "hostCollection": true}})
                                .to_string(),
                        ),
                        1 => (
                            "429 Too Many Requests",
                            json!({"error": "slow down"}).to_string(),
                        ),
                        2 => ("404 Not Found", json!({}).to_string()),
                        _ => ("500 Internal Server Error", json!({}).to_string()),
                    }
                } else if first.contains("/probe/data-security/work")
                    || first.contains("/probe/data-observability/work")
                    || first.contains("/probe/network-device/list")
                    || first.contains("/probe/discovery-scan/list")
                {
                    (
                        "200 OK",
                        json!({"items": [], "devices": [], "scans": []}).to_string(),
                    )
                } else {
                    ("200 OK", json!({}).to_string())
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            });
        }
    });

    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        format!("http://127.0.0.1:{port}"),
    );
    let cfg = ProbeConfig::from_env(&EnvSource::from_pairs(env_map), None)?;
    let daemon = ProbeDaemon::new(cfg)?;

    // 1. Diagnostics snapshot + process memory reader
    let diag = daemon.diagnostics(Utc::now());
    assert!(diag["monitoringWorkers"].is_number());
    let (rss, _) = read_process_memory_bytes();
    assert!(rss > 0);

    // 2. refresh_pending_work_flags_once: 200 -> active features, 429 -> busy backoff, 404 -> stop refreshing
    // Note: ProbePendingWorkGate starts with refresh enabled once `pendingWorkRefreshInMs` is advertised;
    // force refresh window by updating with a 0-timestamp alive answer.
    let _ = daemon.pending_work.update_from_alive_response(
        &json!({"pendingWork": {"vmware": false, "hostCollection": false}, "pendingWorkRefreshInMs": 5000}),
        0,
    );
    let active = daemon.refresh_pending_work_flags_once().await?;
    assert!(!active.is_empty());

    // Trigger 429 backoff
    let _ = daemon.pending_work.update_from_alive_response(
        &json!({"pendingWork": {"vmware": false}, "pendingWorkRefreshInMs": 5000}),
        0,
    );
    let _ = daemon.refresh_pending_work_flags_once().await?;

    // Trigger 404 stop_refreshing on a fresh daemon (no busy backoff)
    let mut env_map2 = BTreeMap::new();
    env_map2.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    env_map2.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map2.insert(
        "ONEUPTIME_URL".to_string(),
        format!("http://127.0.0.1:{port}"),
    );
    let cfg2 = ProbeConfig::from_env(&EnvSource::from_pairs(env_map2), None)?;
    let daemon2 = ProbeDaemon::new(cfg2)?;
    let _ = daemon2.pending_work.update_from_alive_response(
        &json!({"pendingWork": {}, "pendingWorkRefreshInMs": 5000}),
        0,
    );
    let _ = daemon2.refresh_pending_work_flags_once().await?;
    assert!(!daemon2.pending_work.should_refresh(u64::MAX));

    // 3. run_slow_auxiliary_tick & run_minute_auxiliary_tick (fast interval so no 15s jitter sleep!)
    let mut daemon3 = daemon2;
    daemon3.auxiliary_minute_interval = Duration::from_secs(1);
    daemon3.run_slow_auxiliary_tick().await;
    let shutdown = ShutdownController::new().subscribe();
    daemon3.run_minute_auxiliary_tick(&shutdown).await;

    // 4. run_fast_auxiliary_tick & wake_features across all remaining features + ProbePendingWorkFeature round-trip
    let wakeups = DaemonWakeups::default();
    daemon3.run_fast_auxiliary_tick(&wakeups).await;
    daemon3
        .wake_features(&[
            ProbePendingWorkFeature::OpenStackChecks,
            ProbePendingWorkFeature::DataSecurity,
            ProbePendingWorkFeature::DataObservability,
            ProbePendingWorkFeature::NetworkDevices,
            ProbePendingWorkFeature::DiscoveryScans,
            ProbePendingWorkFeature::PacketCaptures,
        ])
        .await;
    for feat in [
        ProbePendingWorkFeature::MonitorTests,
        ProbePendingWorkFeature::VMware,
        ProbePendingWorkFeature::XcpNg,
        ProbePendingWorkFeature::StorageArray,
        ProbePendingWorkFeature::HostCollection,
        ProbePendingWorkFeature::OpenStackWork,
        ProbePendingWorkFeature::OpenStackChecks,
        ProbePendingWorkFeature::NetworkDeviceDiagnostics,
        ProbePendingWorkFeature::PacketCaptures,
        ProbePendingWorkFeature::DiscoveryScans,
        ProbePendingWorkFeature::NetworkDevices,
        ProbePendingWorkFeature::DataSecurity,
        ProbePendingWorkFeature::DataObservability,
        ProbePendingWorkFeature::Monitors,
    ] {
        assert!(!feat.as_str().is_empty());
        assert_eq!(ProbePendingWorkFeature::parse(feat.as_str()), Some(feat));
    }
    assert_eq!(ProbePendingWorkFeature::parse("unknown"), None);

    // 5. Dedicated Prometheus scrape listener (`OPENTELEMETRY_PROMETHEUS_PORT`) in daemon/runtime.rs
    let prom_probe_l = TcpListener::bind("127.0.0.1:0").await?;
    let prom_port = prom_probe_l.local_addr()?.port();
    drop(prom_probe_l);
    let main_probe_l = TcpListener::bind("127.0.0.1:0").await?;
    let main_port = main_probe_l.local_addr()?.port();
    drop(main_probe_l);
    let mut prom_env = BTreeMap::new();
    prom_env.insert(
        "PROBE_ID".to_string(),
        "11111111-2222-3333-4444-555555555555".to_string(),
    );
    prom_env.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    prom_env.insert(
        "ONEUPTIME_URL".to_string(),
        format!("http://127.0.0.1:{port}"),
    );
    prom_env.insert("PORT".to_string(), main_port.to_string());
    prom_env.insert(
        "OPENTELEMETRY_PROMETHEUS_PORT".to_string(),
        prom_port.to_string(),
    );
    prom_env.insert(
        "OPENTELEMETRY_PROMETHEUS_HOST".to_string(),
        "127.0.0.1".to_string(),
    );
    let prom_cfg = ProbeConfig::from_env(&EnvSource::from_pairs(prom_env), None)?;
    let prom_daemon = ProbeDaemon::new(prom_cfg)?;
    let rt = RuntimeState::new("probe", "OneUptime", "18.8.0", "test");
    let prom_sd = ShutdownController::new();
    let d_task = tokio::spawn(prom_daemon.run_with_shutdown(rt.clone(), prom_sd.subscribe()));
    let mut scraped = String::new();
    for _ in 0..200 {
        if let Ok(mut conn) = tokio::net::TcpStream::connect(("127.0.0.1", prom_port)).await {
            let _ = conn
                .write_all(b"GET /metrics HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
                .await;
            let mut resp = Vec::new();
            let _ = conn.read_to_end(&mut resp).await;
            let txt = String::from_utf8_lossy(&resp);
            if txt.starts_with("HTTP/1.1 200") {
                scraped = txt.into_owned();
                // How late it is, is told once it has run for a moment.
                if scraped.contains("\nprocess_runtime_nodejs_eventloop_lag") {
                    break;
                }
            }
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        !scraped.is_empty(),
        "expected 200 from Prometheus /metrics port"
    );
    for metric in process::ALL {
        let name = metric.name.replace('.', "_");
        assert!(scraped.contains(&format!("\n{name}")), "{name}: {scraped}");
    }
    prom_sd.trigger(rt.gate());
    let _ = tokio::time::timeout(Duration::from_secs(5), d_task).await;

    srv.abort();
    Ok(())
}
