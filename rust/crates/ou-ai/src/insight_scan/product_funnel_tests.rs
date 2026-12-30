use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use chrono::{Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::json;
use tokio::net::TcpListener;
use uuid::Uuid;

use super::super::rum_ux::ActiveRumApplication;
use super::{
    evaluate_correlation, rank_drops, FunnelSource, FunnelWindows, NetworkSpanSummary,
    ProductFunnelDropDetector, QualifiedFunnelDrop, SessionErrorSummary, StepDropDecision,
};

fn drop_item(app_id: &str, funnel: &str, pp: f64, rel: f64, step: usize) -> QualifiedFunnelDrop {
    let now = Utc::now();
    QualifiedFunnelDrop {
        app: ActiveRumApplication {
            id: app_id.to_string(),
            object_id: Uuid::new_v4(),
            name: format!("App {app_id}"),
            app_identifier: app_id.to_string(),
        },
        saved_view_id: None,
        funnel_name: funnel.to_string(),
        funnel_source: FunnelSource::InferredTransition,
        funnel_key: funnel.to_string(),
        decision: StepDropDecision {
            is_drop: true,
            step_index: step,
            from_kind: "page".to_string(),
            from_name: "/cart".to_string(),
            to_kind: "page".to_string(),
            to_name: "/pay".to_string(),
            recent_entered: 100,
            recent_converted: 40,
            recent_conversion_rate_percent: 40.0,
            baseline_entered: 100,
            baseline_converted: 70,
            baseline_conversion_rate_percent: 70.0,
            percentage_point_drop: pp,
            relative_drop_percent: rel,
            severity: "High",
        },
        window_start: now,
        window_end: now,
        baseline_start: now,
        baseline_end: now,
    }
}

#[test]
fn rank_drops_tiebreaks_by_relative_drop_and_key_and_deduplicates() {
    let d1 = drop_item("app-b", "checkout", 20.0, 30.0, 1);
    let d2 = drop_item("app-a", "checkout", 20.0, 30.0, 1);
    let d3 = drop_item("app-a", "signup", 20.0, 45.0, 1);
    let d_dup = drop_item("app-a", "checkout", 20.0, 30.0, 1);

    let ranked = rank_drops(vec![d1, d2, d3, d_dup]);
    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0].funnel_key, "signup");
    assert_eq!(ranked[1].app.id, "app-a");
    assert_eq!(ranked[2].app.id, "app-b");
}

#[test]
fn evaluate_correlation_covers_errors_and_network_latency_and_error_rate() {
    let errors = SessionErrorSummary {
        recent_sessions: 100,
        recent_error_sessions: 15,
        baseline_sessions: 100,
        baseline_error_sessions: 2,
        recent_app_version: Some("2.0.0".to_string()),
        baseline_app_version: Some("1.9.0".to_string()),
    };
    let net = NetworkSpanSummary {
        recent_spans: 100,
        recent_error_spans: 20,
        recent_p95_ms: 2500.0,
        baseline_spans: 100,
        baseline_error_spans: 2,
        baseline_p95_ms: 400.0,
    };
    let corr = evaluate_correlation(Some(&errors), Some(&net), None);
    assert!(corr.is_some());
    if let Some(corr) = corr {
        let json = corr.to_json();
        assert!(json["recentErrorSessionRatePercent"].is_number());
        assert!(corr.reasons.len() >= 2);
    }
}

#[tokio::test]
async fn network_spans_reads_clickhouse_rows_handles_empty_ids_and_errors(
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let rows_body = format!(
        "{}\n{}\n",
        json!({
            "rumApplicationId": "  ",
            "recentSpans": 5,
            "recentErrorSpans": 1,
            "recentP95Ms": 120.0,
            "baselineSpans": 5,
            "baselineErrorSpans": 0,
            "baselineP95Ms": 90.0
        }),
        json!({
            "rumApplicationId": "App-One",
            "recentSpans": 50,
            "recentErrorSpans": 12,
            "recentP95Ms": 1800.5,
            "baselineSpans": 40,
            "baselineErrorSpans": 1,
            "baselineP95Ms": 220.0
        })
    );
    let app = Router::new().route(
        "/",
        post(move || {
            let body = rows_body.clone();
            async move { (StatusCode::OK, body) }
        }),
    );
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let now = Utc::now();
    let windows = FunnelWindows {
        baseline_start: now - Duration::hours(25),
        recent_start: now - Duration::hours(1),
        now,
    };
    let project_id = Uuid::new_v4();
    let ch_ok = ClickHouseClient::new(ClickHouseConfig::new(format!("http://{addr}")))?;

    // Empty ids -> empty map without network call
    assert!(
        ProductFunnelDropDetector::network_spans(&ch_ok, project_id, &[], windows)
            .await
            .is_empty()
    );

    // Real mock CH response -> skips blank id, lowercases "App-One"
    let spans = ProductFunnelDropDetector::network_spans(
        &ch_ok,
        project_id,
        &["App-One".to_string()],
        windows,
    )
    .await;
    let summary = spans.get("app-one").ok_or("expected app-one summary")?;
    assert_eq!(summary.recent_spans, 50);
    assert_eq!(summary.recent_error_spans, 12);
    assert_eq!(summary.baseline_spans, 40);
    server.abort();

    // Unreachable ClickHouse -> returns empty map cleanly
    let ch_err = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    assert!(ProductFunnelDropDetector::network_spans(
        &ch_err,
        project_id,
        &["app-one".to_string()],
        windows
    )
    .await
    .is_empty());
    Ok(())
}
