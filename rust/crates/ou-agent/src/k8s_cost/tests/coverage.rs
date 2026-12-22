//! Coverage tests for `k8s_cost/collector.rs` (service discovery, metrics probing,
//! Kubecost window completeness, correction tracker, health assessment, and Prometheus peaks).

use super::super::collector::{
    assess_cost_health, build_k8s_discovery_client, discover_and_bind_cost_engine,
    discover_cost_engine_candidates, discover_existing_engine_from_k8s,
    fetch_prometheus_memory_peaks, is_kubecost_window_complete, probe_engine_metrics_url,
    reconcile_kubecost_corrections, scrape_target_from_metrics_url, CorrectionTracker,
    CostHealthInput,
};
use super::super::*;
use crate::health::HealthState;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::Router;
use chrono::{TimeZone, Utc};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn k8s_cost_discovery_metrics_probe_health_corrections_and_prometheus() -> TestResult {
    // 1. discover_cost_engine_candidates edge cases
    assert!(discover_cost_engine_candidates(&json!({})).is_empty());
    let svcs = json!({
        "items": [
            {"metadata": {}},
            {"metadata": {"namespace": "default"}},
            {"metadata": {"namespace": "ou", "name": "opencost", "labels": {"app.kubernetes.io/part-of": "oneuptime"}}, "spec": {"ports": [{"port": 9003}]}},
            {"metadata": {"namespace": "default", "name": "nginx"}, "spec": {"ports": [{"port": 80}]}},
            {"metadata": {"namespace": "opencost", "name": "opencost", "labels": {"app": "opencost"}}, "spec": {"ports": []}},
            {"metadata": {"namespace": "opencost", "name": "opencost", "labels": {"app": "opencost"}}, "spec": {"ports": [{"port": 8080}]}},
            {"metadata": {"namespace": "kubecost", "name": "kubecost-cost-analyzer"}, "spec": {"ports": [{"port": 9090}, {"port": 9003}]}},
        ]
    });
    let cands = discover_cost_engine_candidates(&svcs);
    assert_eq!(cands.len(), 2);
    assert_eq!(cands[0].engine, "Kubecost");
    assert_eq!(cands[1].engine, "OpenCost");
    assert!(cands[1].candidate_metrics_urls[0].ends_with(":8080/metrics"));

    // 2. is_kubecost_window_complete: max_hold elapsed, cluster_last_collected lag, alloc end lag & complete, empty allocs
    let we = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("ts")?;
    let max_hold = Duration::from_secs(3 * 3600);
    assert!(is_kubecost_window_complete(
        &[],
        we,
        Some(we - chrono::Duration::minutes(30)),
        we + chrono::Duration::hours(4),
        max_hold
    ));
    assert!(!is_kubecost_window_complete(
        &[],
        we,
        Some(we - chrono::Duration::minutes(5)),
        we + chrono::Duration::minutes(10),
        max_hold
    ));
    assert!(is_kubecost_window_complete(
        &[],
        we,
        Some(we),
        we + chrono::Duration::minutes(10),
        max_hold
    ));
    let incomplete_alloc: EngineAllocation = serde_json::from_value(json!({
        "name": "pod-a",
        "window": {
            "start": "2026-06-01T11:00:00Z",
            "end": "2026-06-01T11:20:00Z"
        }
    }))?;
    assert!(!is_kubecost_window_complete(
        &[incomplete_alloc],
        we,
        None,
        we + chrono::Duration::minutes(5),
        max_hold
    ));
    let complete_alloc: EngineAllocation = serde_json::from_value(json!({
        "name": "pod-a",
        "end": "2026-06-01T11:59:30Z"
    }))?;
    assert!(is_kubecost_window_complete(
        &[complete_alloc],
        we,
        None,
        we + chrono::Duration::minutes(5),
        max_hold
    ));

    // 3. CorrectionTracker full lifecycle (3 stages + removal + missing window + record_error)
    let mut tracker = CorrectionTracker::default();
    let ws_ms = 1_700_000_000_000i64;
    let we_ms = ws_ms + 3_600_000;
    tracker.record_shipped(ws_ms, we_ms, "fp1".to_string());
    assert!(!tracker.record_checked(999, "x".to_string()));
    assert!(tracker.due_windows(we_ms + 36 * 3_600_000, 5).len() == 1);
    assert!(tracker.record_checked(we_ms, "fp2".to_string()));
    assert!(!tracker.record_checked(we_ms, "fp2".to_string()));
    assert!(tracker.record_checked(we_ms, "fp3".to_string()));
    assert_eq!(tracker.health_summary().windows_to_read_again, 0);
    assert_eq!(tracker.health_summary().windows_corrected, 2);
    tracker.record_error("net err".to_string());
    assert_eq!(
        tracker.health_summary().last_correction_error.as_deref(),
        Some("net err")
    );

    // 4. assess_cost_health: poll fail, ship fail, stale shipped, stale startup (never shipped)
    let (ok_h, reasons) = assess_cost_health(CostHealthInput {
        consecutive_poll_failures: 3,
        consecutive_ship_failures: 3,
        max_poll_failures: 3,
        last_shipped_end_ms: None,
        latest_closed_end_ms: 10_000,
        window_ms: 3_600_000,
        stale_windows: 2,
        started_at_ms: 0,
        now_ms: 10 * 3_600_000,
        last_poll_error: Some("poll err"),
        last_ship_error: Some("ship err"),
    });
    assert!(!ok_h && reasons.len() == 3, "{reasons:?}");
    let (ok_stale, stale_r) = assess_cost_health(CostHealthInput {
        consecutive_poll_failures: 0,
        consecutive_ship_failures: 0,
        max_poll_failures: 3,
        last_shipped_end_ms: Some(0),
        latest_closed_end_ms: 5 * 3_600_000,
        window_ms: 3_600_000,
        stale_windows: 2,
        started_at_ms: 0,
        now_ms: 5 * 3_600_000,
        last_poll_error: None,
        last_ship_error: None,
    });
    assert!(!ok_stale && stale_r[0].contains("stale"), "{stale_r:?}");

    // 5. scrape_target_from_metrics_url & build_k8s_discovery_client
    let grp = scrape_target_from_metrics_url("http://opencost.svc:9003/metrics", "OpenCost")
        .ok_or("scrape target")?;
    assert_eq!(grp.targets, vec!["opencost.svc:9003"]);
    assert!(scrape_target_from_metrics_url("not-a-url", "OpenCost").is_none());
    let _ = build_k8s_discovery_client("/nonexistent/ca.crt")?;

    // 6. Local mock HTTP server for probe_engine_metrics_url, discover_existing_engine_from_k8s, and fetch_prometheus_memory_peaks
    let app = Router::new()
        .route(
            "/metrics-ok",
            get(|| async { "node_cpu_hourly_cost 0.03\n" }),
        )
        .route("/metrics-empty", get(|| async { "up 1\n" }))
        .route(
            "/metrics-500",
            get(|| async { StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route(
            "/api/v1/services",
            get(|| async {
                axum::Json(json!({
                    "items": [{
                        "metadata": {"namespace": "kc", "name": "kubecost-cost-analyzer"},
                        "spec": {"ports": [{"port": 9090}]}
                    }]
                }))
            }),
        )
        .route(
            "/prom-fail/api/v1/query",
            get(|| async { StatusCode::BAD_GATEWAY }),
        )
        .route(
            "/prom-bad-status/api/v1/query",
            get(|| async { axum::Json(json!({"status": "error"})) }),
        )
        .route(
            "/prom-ok/api/v1/query",
            get(|| async {
                axum::Json(json!({
                    "status": "success",
                    "data": {
                        "result": [{
                            "metric": {"namespace": "prod", "pod": "web-0", "container": "app"},
                            "value": [1700000000, "1048576"]
                        }]
                    }
                }))
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let http = reqwest::Client::new();

    // probe_engine_metrics_url: empty candidates, non-matching/500/connect-err fallback to match
    assert!(probe_engine_metrics_url(&http, &[]).await.is_err());
    let found = probe_engine_metrics_url(
        &http,
        &[
            format!("{base}/metrics-empty"),
            format!("{base}/metrics-500"),
            "http://127.0.0.1:1/metrics".to_string(),
            format!("{base}/metrics-ok"),
        ],
    )
    .await?;
    assert!(found.ends_with("/metrics-ok"));
    assert!(
        probe_engine_metrics_url(&http, &[format!("{base}/metrics-empty")])
            .await
            .is_err()
    );

    // discover_existing_engine_from_k8s returns None when candidate service DNS isn't reachable
    let cfg = K8sCostConfig::from_env(&ou_config::EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://127.0.0.1:9"),
        ("ONEUPTIME_INGESTION_KEY", "test-key"),
        ("CLUSTER_NAME", "prod-cluster"),
        ("COST_ENGINE_URL", "auto"),
    ]))?;
    assert!(
        discover_existing_engine_from_k8s(&http, &http, &base, Some("tok"), &cfg)
            .await
            .is_none()
    );

    // fetch_prometheus_memory_peaks: ok, HTTP 502, status!=success, invalid URL
    let ws = we - chrono::Duration::hours(1);
    let peaks =
        fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-ok"), "kubelet", ws, we).await;
    assert_eq!(
        peaks.get(&peak_key("prod", "web-0", "app")),
        Some(&1_048_576.0)
    );
    assert!(
        fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-fail"), "kubelet", ws, we)
            .await
            .is_empty()
    );
    assert!(fetch_prometheus_memory_peaks(
        &http,
        &format!("{base}/prom-bad-status"),
        "kubelet",
        ws,
        we
    )
    .await
    .is_empty());
    assert!(
        fetch_prometheus_memory_peaks(&http, "://bad-url", "kubelet", ws, we)
            .await
            .is_empty()
    );

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn k8s_cost_discover_bind_and_reconcile_kubecost_corrections() -> TestResult {
    let ship_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sf = Arc::clone(&ship_fail);
    let alloc_fail = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let af = Arc::clone(&alloc_fail);

    let app = Router::new()
        .route("/metrics", get(|| async { "node_cpu_hourly_cost 0.04\n" }))
        .route(
            "/allocation/compute",
            get(move || {
                let af = Arc::clone(&af);
                async move {
                    if af.load(std::sync::atomic::Ordering::SeqCst) {
                        return (StatusCode::BAD_GATEWAY, axum::Json(json!({})));
                    }
                    (
                        StatusCode::OK,
                        axum::Json(json!({
                            "code": 200,
                            "data": [{
                                "prod/web": {
                                    "name": "prod/web",
                                    "properties": {"namespace": "prod", "pod": "web-0", "container": "app"},
                                    "cpuCost": 1.25,
                                    "ramCost": 0.75,
                                    "totalCost": 2.0
                                }
                            }]
                        })),
                    )
                }
            }),
        )
        .route(
            "/kubernetes-cost-ingest/allocations",
            post(move || {
                let sf = Arc::clone(&sf);
                async move {
                    if sf.load(std::sync::atomic::Ordering::SeqCst) {
                        StatusCode::INTERNAL_SERVER_ERROR
                    } else {
                        StatusCode::OK
                    }
                }
            }),
        )
        .route("/api/v1/services", get(|| async { axum::Json(json!({"items": []})) }));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");
    let http = reqwest::Client::new();
    let health = Arc::new(HealthState::new("k8s-cost"));

    // 1. Explicit engine binding with reachable /metrics + K8s token file read
    let tmp = tempfile::tempdir()?;
    let tok = tmp.path().join("token");
    std::fs::write(&tok, "sa-token\n")?;
    let mut cfg = K8sCostConfig::from_env(&ou_config::EnvSource::from_pairs([
        ("ONEUPTIME_URL", base.as_str()),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "prod"),
        ("COST_ENGINE_URL", base.as_str()),
        ("PREFER_EXISTING_COST_ENGINE", "true"),
    ]))?;
    cfg.kubernetes_token_path = tok.display().to_string();
    let (engine, mut eng_client) =
        discover_and_bind_cost_engine(&cfg, Some(&base), Some(&http), &http, &health)
            .await
            .ok_or("expected discovered engine")?;
    assert_eq!(engine.base_url, base);

    // 2. Explicit engine with unreachable metrics sets metrics error cleanly
    let bad_cfg = K8sCostConfig::from_env(&ou_config::EnvSource::from_pairs([
        ("ONEUPTIME_URL", base.as_str()),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "prod"),
        ("COST_ENGINE_URL", "http://127.0.0.1:1"),
    ]))?;
    assert!(
        discover_and_bind_cost_engine(&bad_cfg, None, None, &http, &health)
            .await
            .is_some()
    );

    // 3. `reconcile_kubecost_corrections`: happy ship, ship HTTP 500 error, and engine fetch error
    let shipper = CostShipper::new(
        base.clone(),
        "k".to_string(),
        "prod".to_string(),
        "1.0".to_string(),
        100,
        1,
        http.clone(),
    );
    let mut tracker = CorrectionTracker::default();
    let ws_ms = 1_700_000_000_000i64;
    let we_ms = ws_ms + 3_600_000;
    tracker.record_shipped(ws_ms, we_ms, "old-fp".to_string());
    reconcile_kubecost_corrections(
        &mut eng_client,
        &shipper,
        &cfg,
        Some(&engine),
        &mut tracker,
        we_ms + 36 * 3_600_000,
        &health,
    )
    .await;
    assert_eq!(tracker.health_summary().windows_corrected, 1);

    // Ship error path
    ship_fail.store(true, std::sync::atomic::Ordering::SeqCst);
    tracker.record_shipped(ws_ms + 7_200_000, we_ms + 7_200_000, "other-fp".to_string());
    reconcile_kubecost_corrections(
        &mut eng_client,
        &shipper,
        &cfg,
        Some(&engine),
        &mut tracker,
        we_ms + 7_200_000 + 36 * 3_600_000,
        &health,
    )
    .await;
    assert!(tracker.health_summary().last_correction_error.is_some());

    // Engine fetch error path
    alloc_fail.store(true, std::sync::atomic::Ordering::SeqCst);
    tracker.record_shipped(
        ws_ms + 14_400_000,
        we_ms + 14_400_000,
        "third-fp".to_string(),
    );
    reconcile_kubecost_corrections(
        &mut eng_client,
        &shipper,
        &cfg,
        Some(&engine),
        &mut tracker,
        we_ms + 14_400_000 + 36 * 3_600_000,
        &health,
    )
    .await;
    assert!(tracker.health_summary().last_correction_error.is_some());

    srv.abort();
    Ok(())
}
