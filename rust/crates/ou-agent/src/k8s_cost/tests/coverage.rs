//! Coverage tests for `k8s_cost/collector.rs` (metrics probing,
//! health assessment, and Prometheus peaks).

use super::super::collector::{
    assess_cost_health, fetch_prometheus_memory_peaks, probe_engine_metrics_url,
    scrape_target_from_metrics_url, CostHealthInput,
};
use super::super::*;
use axum::http::StatusCode;
use axum::routing::get;
use axum::Router;
use chrono::{TimeZone, Utc};
use serde_json::json;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn k8s_cost_discovery_metrics_probe_health_corrections_and_prometheus() -> TestResult {
    let we = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("ts")?;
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

    // 5. scrape_target_from_metrics_url
    let grp = scrape_target_from_metrics_url("http://opencost.svc:9003/metrics", "OpenCost")
        .ok_or("scrape target")?;
    assert_eq!(grp.targets, vec!["opencost.svc:9003"]);
    assert!(scrape_target_from_metrics_url("not-a-url", "OpenCost").is_none());

    // 6. Local mock HTTP server for probe_engine_metrics_url and fetch_prometheus_memory_peaks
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
