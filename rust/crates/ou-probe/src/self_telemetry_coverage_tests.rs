use super::*;
use crate::config::ProbeConfig;
use ou_config::EnvSource;
use serde_json::json;
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

#[tokio::test]
async fn self_telemetry_covers_config_debug_post_gzipped_and_export_errors() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let srv = tokio::spawn(async move {
        for i in 0..2 {
            if let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let _ = s.read(&mut buf).await;
                let status = if i == 0 {
                    "200 OK"
                } else {
                    "500 Internal Server Error"
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.shutdown().await;
            }
        }
    });

    let mut env_map = BTreeMap::new();
    env_map.insert(
        "PROBE_KEY".to_string(),
        "k-valid-1234567890abcdef".to_string(),
    );
    env_map.insert(
        "ONEUPTIME_URL".to_string(),
        format!("http://127.0.0.1:{port}"),
    );
    env_map.insert(
        "OTEL_EXPORTER_OTLP_ENDPOINT".to_string(),
        format!("http://127.0.0.1:{port}"),
    );
    env_map.insert(
        "OTEL_EXPORTER_OTLP_HEADERS".to_string(),
        "x-api-key=abc".to_string(),
    );
    env_map.insert("ENABLE_PROFILING".to_string(), "true".to_string());
    env_map.insert(
        "PYROSCOPE_SERVER_ADDRESS".to_string(),
        "http://pyro.local:4040".to_string(),
    );
    let env = EnvSource::from_pairs(env_map);
    let probe_cfg = ProbeConfig::from_env(&env, None)?;

    let tel_cfg = ProbeSelfTelemetryConfig::from_probe_config(&probe_cfg);
    assert!(format!("{tel_cfg:?}").contains("ProbeSelfTelemetryConfig"));
    let telemetry = ProbeSelfTelemetry::new(&probe_cfg, Instant::now(), Arc::new(|| 3usize))?;
    assert!(format!("{telemetry:?}").contains("ProbeSelfTelemetry"));
    assert_eq!(
        telemetry.config().oneuptime_base_url,
        format!("http://127.0.0.1:{port}")
    );
    telemetry.log_profiling_status();

    let dest_ok = SignalDestination {
        url: format!("http://127.0.0.1:{port}/v1/metrics"),
        headers: BTreeMap::from([("x-test".to_string(), "1".to_string())]),
        resource: telemetry.config().resource.clone(),
        is_self_monitoring: true,
        use_delta_metrics: true,
    };
    telemetry
        .post_gzipped_otlp(
            &dest_ok,
            OtlpSignal::Metrics,
            &json!({"resourceMetrics": []}),
        )
        .await
        .map_err(|e| e.to_string())?;
    let err_500 = telemetry
        .post_gzipped_otlp(&dest_ok, OtlpSignal::Logs, &json!({"resourceLogs": []}))
        .await
        .err()
        .ok_or("expected 500 error")?;
    assert!(err_500.contains("500"));
    telemetry.report_export_error(&dest_ok, OtlpSignal::Logs, &err_500);
    telemetry.report_export_error(&dest_ok, OtlpSignal::Logs, &err_500); // rate-limited repeat
    let dest_env = SignalDestination {
        is_self_monitoring: false,
        ..dest_ok
    };
    telemetry.report_export_error(&dest_env, OtlpSignal::Traces, "timeout");
    let _ = srv.await;
    Ok(())
}
