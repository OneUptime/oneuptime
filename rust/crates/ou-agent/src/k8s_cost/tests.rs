mod coverage;

use super::*;
use crate::config::{AgentRuntimeConfig, CollectorKind};
use crate::framework::build_http_client;
use crate::health::HealthState;
use crate::otlp::{OtlpExporter, OtlpExporterConfig};
use crate::test_support::joined;
use axum::routing::{get, post};
use axum::Router;
use flate2::read::GzDecoder;
use parking_lot::Mutex;
use serde_json::json;
use std::future::IntoFuture;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Serves `app` on an ephemeral loopback port for the rest of the test.
async fn serve(app: Router) -> Result<SocketAddr, Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(addr)
}

fn utc(raw: &str) -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

#[test]
fn allocation_rows_prefer_engine_windows_and_only_name_sentinel_namespaces() -> TestResult {
    let (ws, we) = (utc("2026-01-01T00:00:00Z")?, utc("2026-01-01T01:00:00Z")?);
    let windowed = EngineAllocation {
        name: Some("web-1".to_string()),
        window: Some(EngineWindow {
            start: Some("2026-06-01T10:00:00Z".to_string()),
            end: Some("2026-06-01T11:00:00Z".to_string()),
        }),
        ..EngineAllocation::default()
    };
    let row = map_allocation_to_row(&windowed, ws, we);
    assert_eq!(
        row.namespace, "",
        "a plain allocation name is not a namespace"
    );
    assert_eq!(row.window_start, "2026-06-01T10:00:00Z");
    assert_eq!(row.window_end, "2026-06-01T11:00:00Z");

    let nameless = map_allocation_to_row(&EngineAllocation::default(), ws, we);
    assert_eq!(nameless.namespace, "");
    assert_eq!(nameless.window_start, "2026-01-01T00:00:00.000Z");
    assert_eq!(nameless.window_end, "2026-01-01T01:00:00.000Z");
    Ok(())
}

#[test]
fn memory_peaks_only_land_on_rows_with_a_matching_identity() {
    let row = KubernetesCostAllocationIngestRow {
        namespace: "prod".to_string(),
        pod_name: "api-1".to_string(),
        container_name: "web".to_string(),
        ..KubernetesCostAllocationIngestRow::default()
    };
    let mut rows = vec![row];
    attach_memory_peaks(&mut rows, &HashMap::new());
    assert_eq!(rows[0].ram_bytes_usage_max, None);
    attach_memory_peaks(
        &mut rows,
        &HashMap::from([(peak_key("prod", "api-2", "web"), 7.0)]),
    );
    assert_eq!(rows[0].ram_bytes_usage_max, None);
}

#[test]
fn memory_peak_promql_quotes_label_values_as_json_strings() {
    let q = build_memory_peak_promql("cad\"visor", Some(("cluster", "eu\\1")), 0);
    assert_eq!(
        q,
        r#"max by (namespace, pod, container) (max_over_time(container_memory_working_set_bytes{job="cad\"visor",container!="",container!="POD",cluster="eu\\1"}[1s]))"#
    );
}

#[tokio::test]
async fn collector_ships_on_its_first_tick_and_reports_no_peak_source_without_prometheus(
) -> TestResult {
    let shipped = Arc::new(Mutex::new(Vec::<KubernetesCostIngestPayload>::new()));
    let sink = shipped.clone();
    let app = Router::new()
        .route(
            "/allocation",
            get(|| async {
                axum::Json(json!({
                    "code": 200,
                    "data": [{"prod/api/web": {
                        "name": "prod/api/web",
                        "properties": {"namespace": "prod", "pod": "api-1", "container": "web"},
                        "cpuCost": 1.0
                    }}]
                }))
            }),
        )
        .route(
            "/telemetry/kubernetes-cost/ingest",
            post(move |body: axum::body::Bytes| {
                let sink = sink.clone();
                async move {
                    let mut text = String::new();
                    let _ = GzDecoder::new(&body[..]).read_to_string(&mut text);
                    let parsed = serde_json::from_str::<KubernetesCostIngestPayload>(&text);
                    sink.lock().extend(parsed.ok());
                    StatusCode::OK
                }
            }),
        );
    let base_url = format!("http://{}", serve(app).await?);
    let env = Arc::new(EnvSource::from_pairs([
        ("ONEUPTIME_URL", base_url.as_str()),
        ("ONEUPTIME_INGESTION_KEY", "cost-token"),
        ("CLUSTER_NAME", "eks-prod"),
        ("COST_ENGINE_URL", base_url.as_str()),
        ("COST_ALLOCATION_PATH", "/allocation"),
        ("LOOKBACK_WINDOWS", "1"),
    ]));
    let ctx = CollectorContext {
        config: Arc::new(AgentRuntimeConfig::from_env(
            vec![CollectorKind::K8sCost],
            &env,
        )?),
        env,
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
            &base_url,
            "cost-token",
        ))?),
        health: Arc::new(HealthState::new("test")),
        http: build_http_client(None, Duration::from_secs(5), true)?,
    };
    // No interval override: the configured poll interval's first tick fires at once.
    let (tx, rx) = watch::channel(false);
    let handle = tokio::spawn(async move { K8sCostCollector::new().run(ctx, rx).await });
    for _ in 0..100 {
        if !shipped.lock().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tx.send(true)?;
    joined(handle).await??;

    let first = shipped.lock().first().cloned().ok_or("no shipment")?;
    let engine = first.cost_engine.ok_or("engine info")?;
    assert_eq!(engine.engine, "OpenCost");
    assert_eq!(engine.memory_peaks_from.as_deref(), Some(""));
    assert_eq!(first.allocations.len(), 1);
    Ok(())
}

#[tokio::test]
async fn engine_and_prometheus_clients_handle_bad_urls_bodies_and_transport_errors() -> TestResult {
    let app = Router::new()
        .route("/garbage/allocation", get(|| async { "not json" }))
        .route("/prom-text/api/v1/query", get(|| async { "plain text" }))
        .route(
            "/prom-empty/api/v1/query",
            get(|| async { axum::Json(json!({"status": "success", "data": {}})) }),
        );
    let base = format!("http://{}", serve(app).await?);
    let http = build_http_client(None, Duration::from_secs(5), true)?;
    let (ws, we) = (utc("2026-01-01T00:00:00Z")?, utc("2026-01-01T01:00:00Z")?);

    let mut bad_url = CostEngineClient::new("not a url", None, false, http.clone());
    let err = bad_url
        .fetch_allocations(ws, we)
        .await
        .err()
        .ok_or("expected a URL error")?;
    assert!(err.to_string().contains("invalid cost engine URL"), "{err}");
    let mut garbage = CostEngineClient::new(
        format!("{base}/garbage"),
        Some("/allocation".to_string()),
        false,
        http.clone(),
    );
    let err = garbage
        .fetch_allocations(ws, we)
        .await
        .err()
        .ok_or("expected a JSON error")?;
    assert!(err.to_string().contains("cost engine JSON error"), "{err}");
    let mut unreachable = CostEngineClient::new("http://127.0.0.1:1", None, false, http.clone());
    let err = unreachable
        .fetch_allocations(ws, we)
        .await
        .err()
        .ok_or("expected a transport error")?;
    assert!(
        err.to_string().contains("cost engine request error"),
        "{err}"
    );

    for prom in ["prom-text", "prom-empty"] {
        let peaks =
            fetch_prometheus_memory_peaks(&http, &format!("{base}/{prom}"), "c", ws, we).await;
        assert!(peaks.is_empty(), "{prom}");
    }
    Ok(())
}

#[tokio::test]
async fn shipper_ignores_an_unparseable_retry_after_and_uses_its_own_backoff() -> TestResult {
    let calls = Arc::new(Mutex::new(0u32));
    let counter = calls.clone();
    let app = Router::new().route(
        "/telemetry/kubernetes-cost/ingest",
        post(move || {
            let counter = counter.clone();
            async move {
                let mut n = counter.lock();
                *n += 1;
                if *n == 1 {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        [("retry-after", "soon")],
                        "busy",
                    )
                } else {
                    (StatusCode::OK, [("retry-after", "0")], "ok")
                }
            }
        }),
    );
    let base = format!("http://{}", serve(app).await?);
    let http = build_http_client(None, Duration::from_secs(5), true)?;
    let shipper = CostShipper::new(base, "c", "USD", "k", 10, 2, http)
        .with_base_retry_delay(Duration::from_millis(1));
    let row = KubernetesCostAllocationIngestRow {
        namespace: "prod".to_string(),
        ..KubernetesCostAllocationIngestRow::default()
    };
    let started = Instant::now();
    shipper.ship(vec![row], None, false).await?;
    assert_eq!(*calls.lock(), 2);
    // A honoured Retry-After never waits less than a second.
    assert!(started.elapsed() < Duration::from_secs(1));
    Ok(())
}

#[test]
fn allocation_mapping_sentinels_peak_join_and_fingerprints_are_exact(
) -> Result<(), Box<dyn std::error::Error>> {
    let ws = DateTime::parse_from_rfc3339("2026-06-01T10:00:00Z")?.with_timezone(&Utc);
    let we = DateTime::parse_from_rfc3339("2026-06-01T11:00:00Z")?.with_timezone(&Utc);

    let alloc = EngineAllocation {
        name: Some("prod/api/web".to_string()),
        properties: Some(EngineAllocationProperties {
            namespace: Some("prod".to_string()),
            controller_kind: Some("deployment".to_string()),
            controller: Some("api".to_string()),
            pod: Some("api-1".to_string()),
            container: Some("web".to_string()),
            node: Some("node-1".to_string()),
            ..EngineAllocationProperties::default()
        }),
        ram_byte_request_average: Some(256_000_000.0),
        ram_byte_usage_average: Some(128_000_000.0),
        ram_byte_limit_average: Some(512_000_000.0),
        cpu_cost: Some(1.5),
        cpu_cost_adjustment: Some(-0.25),
        ram_cost: Some(0.5),
        total_cost: Some(1.75),
        ..EngineAllocation::default()
    };
    let idle = EngineAllocation {
        name: Some("__idle__".to_string()),
        properties: Some(EngineAllocationProperties {
            pod: Some("__idle__".to_string()),
            container: Some("__idle__".to_string()),
            ..EngineAllocationProperties::default()
        }),
        cpu_cost: Some(0.4),
        total_cost: Some(0.4),
        ..EngineAllocation::default()
    };

    let mut rows = vec![
        map_allocation_to_row(&alloc, ws, we),
        map_allocation_to_row(&idle, ws, we),
    ];
    assert_eq!(rows[0].ram_bytes_request_average, Some(256_000_000.0));
    assert_eq!(rows[0].ram_bytes_usage_average, Some(128_000_000.0));
    assert_eq!(rows[0].ram_bytes_limit_average, Some(512_000_000.0));
    assert!((rows[0].cpu_cost - 1.25).abs() < 1e-9);
    assert_eq!(rows[1].namespace, "__idle__");
    assert_eq!(rows[1].pod_name, "");
    assert_eq!(rows[1].container_name, "");

    let peaks = HashMap::from([(peak_key("prod", "api-1", "web"), 300_000_000.0)]);
    attach_memory_peaks(&mut rows, &peaks);
    assert_eq!(rows[0].ram_bytes_usage_max, Some(300_000_000.0));
    assert_eq!(rows[1].ram_bytes_usage_max, None);

    // Order-independent shipmentId & correctionFingerprint
    let mut reversed = rows.clone();
    reversed.reverse();
    let s1 = build_shipment(rows.clone(), false);
    let s2 = build_shipment(reversed.clone(), false);
    assert_eq!(s1.id.len(), 32);
    assert_eq!(s1.id, s2.id);

    let fp1 = correction_fingerprint(&rows);
    let fp2 = correction_fingerprint(&reversed);
    assert_eq!(fp1.len(), 32);
    assert_eq!(fp1, fp2);

    // Tiny float noise below 1e-9 yields identical correctionFingerprint
    let mut noisy = rows.clone();
    noisy[0].cpu_cost += 1e-12;
    assert_eq!(correction_fingerprint(&noisy), fp1);

    // Correction shipment has a different ID from the initial shipment
    let sc = build_shipment(rows, true);
    assert_ne!(sc.id, s1.id);

    // PromQL query format
    let q = build_memory_peak_promql("kubernetes-nodes-cadvisor", Some(("cluster", "c1")), 3600);
    assert!(q.contains("max_over_time(container_memory_working_set_bytes{"));
    assert!(q.contains(r#"container!="POD""#));
    assert!(q.contains("[3600s]"));
    assert_eq!(floor_to_window_ms(3_650_000, 3600), 3_600_000);
    Ok(())
}

#[tokio::test]
async fn cost_engine_probing_prometheus_join_and_gzipped_shipper_work(
) -> Result<(), Box<dyn std::error::Error>> {
    let shipped = Arc::new(Mutex::new(Vec::<KubernetesCostIngestPayload>::new()));
    let shipped_clone = shipped.clone();
    let tokens = Arc::new(Mutex::new(Vec::<String>::new()));
    let tokens_clone = tokens.clone();

    let app = Router::new()
        // /model/allocation returns 404 -> falls through to /allocation/compute (OpenCost)
        .route("/model/allocation", get(|| async { StatusCode::NOT_FOUND }))
        .route(
            "/allocation/compute",
            get(|| async {
                axum::Json(json!({
                    "code": 200,
                    "data": [{
                        "prod/api/web": {
                            "name": "prod/api/web",
                            "properties": {"namespace": "prod", "controllerKind": "deployment", "controller": "api", "pod": "api-1", "container": "web", "node": "n1"},
                            "ramByteRequestAverage": 1000.0,
                            "ramByteUsageAverage": 500.0,
                            "ramByteLimitAverage": 2000.0,
                            "cpuCost": 1.0,
                            "ramCost": 0.5,
                            "totalCost": 1.5
                        },
                        "__idle__": {
                            "name": "__idle__",
                            "cpuCost": 0.2,
                            "totalCost": 0.2
                        }
                    }]
                }))
            }),
        )
        .route(
            "/api/v1/query",
            get(|| async {
                axum::Json(json!({
                    "status": "success",
                    "data": {
                        "resultType": "vector",
                        "result": [{
                            "metric": {"namespace": "prod", "pod": "api-1", "container": "web"},
                            "value": [1700000000, "999999"]
                        }]
                    }
                }))
            }),
        )
        .route(
            "/telemetry/kubernetes-cost/ingest",
            post(move |headers: axum::http::HeaderMap, body: axum::body::Bytes| {
                let sink = shipped_clone.clone();
                let tokens = tokens_clone.clone();
                async move {
                    let token = headers
                        .get("x-oneuptime-token")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string();
                    tokens.lock().push(token);
                    let mut dec = GzDecoder::new(&body[..]);
                    let mut text = String::new();
                    let _ = dec.read_to_string(&mut text);
                    let parsed = serde_json::from_str::<KubernetesCostIngestPayload>(&text);
                    sink.lock().extend(parsed.ok());
                    StatusCode::OK
                }
            }),
        );

    let base_url = format!("http://{}", serve(app).await?);

    let mut env = EnvSource::new();
    env.set("ONEUPTIME_URL", &base_url);
    env.set("ONEUPTIME_INGESTION_KEY", "cost-token");
    env.set("CLUSTER_NAME", "eks-prod");
    env.set("COST_ENGINE_URL", &base_url);
    env.set("COST_PROMETHEUS_URL", &base_url);
    env.set("LOOKBACK_WINDOWS", "1");
    env.set("SHIP_BATCH_SIZE", "1");
    let env = Arc::new(env);
    let rt_cfg = Arc::new(AgentRuntimeConfig::from_env(
        vec![CollectorKind::K8sCost],
        &env,
    )?);
    let ctx = CollectorContext {
        config: rt_cfg,
        env,
        otlp: Arc::new(OtlpExporter::new(OtlpExporterConfig::new(
            &base_url,
            "cost-token",
        ))?),
        health: Arc::new(HealthState::new("test")),
        http: build_http_client(None, Duration::from_secs(5), true)?,
    };

    let col = K8sCostCollector::new().with_interval(Duration::from_millis(40));
    let (tx, rx) = watch::channel(false);
    let handle = tokio::spawn(async move { col.run(ctx, rx).await });
    for _ in 0..40 {
        if shipped.lock().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let _ = tx.send(true);
    joined(handle).await??;

    assert!(tokens.lock().iter().all(|t| t == "cost-token"));
    let payloads = shipped.lock();
    assert!(payloads.len() >= 2);
    // SHIP_BATCH_SIZE=1 split the 2 rows across chunk 0 and chunk 1 with the same shipmentId
    assert_eq!(payloads[0].shipment_id, payloads[1].shipment_id);
    assert_eq!(payloads[0].shipment_chunk, 0);
    assert_eq!(payloads[1].shipment_chunk, 1);
    assert_eq!(
        payloads[0].cost_engine.as_ref().map(|e| e.engine.as_str()),
        Some("OpenCost")
    );
    let has_peak = payloads.iter().any(|p| {
        p.allocations
            .iter()
            .any(|r| r.ram_bytes_usage_max == Some(999_999.0))
    });
    assert!(has_peak);
    Ok(())
}

#[tokio::test]
async fn config_collapse_engine_errors_prometheus_errors_and_shipper_retries(
) -> Result<(), Box<dyn std::error::Error>> {
    // K8sCostConfig missing required env vars and full overrides
    assert!(K8sCostConfig::from_env(&EnvSource::new()).is_err());
    assert!(
        K8sCostConfig::from_env(&EnvSource::from_pairs([("ONEUPTIME_URL", "http://a")])).is_err()
    );
    assert!(K8sCostConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://a"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
    ]))
    .is_err());
    assert!(K8sCostConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://a"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "c"),
    ]))
    .is_err());

    let full_cfg = K8sCostConfig::from_env(&EnvSource::from_pairs([
        ("ONEUPTIME_URL", "http://one/"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "c1"),
        ("COST_ENGINE_URL", "http://oc:9003/"),
        ("COST_ALLOCATION_PATH", "/model/allocation"),
        ("COST_PROMETHEUS_URL", "http://prom:9090/"),
        ("COST_PROMETHEUS_CADVISOR_JOB", "cadvisor"),
        ("WINDOW_SECONDS", "1800"),
        ("POLL_INTERVAL_SECONDS", "60"),
        ("ENGINE_SETTLE_SECONDS", "30"),
        ("LOOKBACK_WINDOWS", "3"),
        ("INCLUDE_IDLE", "false"),
        ("SHIP_BATCH_SIZE", "9999"),
        ("EXPORT_MAX_RETRIES", "2"),
        ("COST_CURRENCY", "EUR"),
    ]))?;
    assert_eq!(full_cfg.window_seconds, 1800);
    assert_eq!(full_cfg.poll_interval_seconds, 60);
    assert_eq!(full_cfg.engine_settle_seconds, 30);
    assert_eq!(full_cfg.lookback_windows, 3);
    assert!(!full_cfg.include_idle);
    assert_eq!(full_cfg.ship_batch_size, MAX_SHIP_BATCH_SIZE);
    assert_eq!(full_cfg.export_max_retries, 2);
    assert_eq!(full_cfg.currency, "EUR");
    assert_eq!(K8sCostCollector::default().name(), "k8s-cost");

    // collapse_by_identity sums duplicate rows including non-finite handling
    let base_row = KubernetesCostAllocationIngestRow {
        window_start: "2026-01-01T00:00:00Z".to_string(),
        window_end: "2026-01-01T01:00:00Z".to_string(),
        namespace: "prod".to_string(),
        controller_kind: "Deployment".to_string(),
        controller_name: "api".to_string(),
        pod_name: "api-1".to_string(),
        container_name: "app".to_string(),
        node_name: "node-1".to_string(),
        cpu_cost: 1.5,
        gpu_cost: 0.5,
        ram_cost: 2.0,
        pv_cost: 0.25,
        network_cost: 0.1,
        load_balancer_cost: 0.2,
        shared_cost: Some(0.3),
        external_cost: Some(0.4),
        total_cost: Some(5.25),
        cpu_core_hours: Some(1.0),
        gpu_hours: Some(0.5),
        ram_byte_hours: Some(1024.0),
        pv_byte_hours: Some(2048.0),
        ..KubernetesCostAllocationIngestRow::default()
    };
    let mut dup = base_row.clone();
    dup.cpu_cost = f64::NAN;
    let collapsed = collapse_by_identity(&[base_row.clone(), dup]);
    assert_eq!(collapsed.len(), 1);
    assert!((collapsed[0].cpu_cost - 1.5).abs() < 1e-9);
    assert!((collapsed[0].ram_cost - 4.0).abs() < 1e-9);
    assert_eq!(collapsed[0].total_cost, Some(10.5));
    assert_eq!(write_cost_1e9(-0.0), "0");
    assert_eq!(write_cost_1e9(f64::INFINITY), "0");

    // Mock server exercising Kubecost path, error statuses, Prometheus errors, and CostShipper retry/fail paths
    let retry_count = Arc::new(Mutex::new(0u32));
    let retry_clone = Arc::clone(&retry_count);
    let app = Router::new()
        .route(
            "/model/allocation",
            get(|| async {
                axum::Json(json!({
                    "code": 200,
                    "data": [{"a": {"name": "prod/api-1/app", "cpuCost": 1.0, "ramCost": 0.5}}]
                }))
            }),
        )
        .route("/bad-500/model/allocation", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
        .route("/bad-500/allocation/compute", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
        .route("/bad-500/allocation", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
        .route("/no-data/allocation", get(|| async { axum::Json(json!({"code": 200})) }))
        .route("/prom-err/api/v1/query", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
        .route("/prom-fail/api/v1/query", get(|| async { axum::Json(json!({"status": "error"})) }))
        .route(
            "/prom-neg/api/v1/query",
            get(|| async {
                axum::Json(json!({
                    "status": "success",
                    "data": {
                        "result": [
                            {"metric": {"namespace": "p", "pod": "p1", "container": "c1"}, "value": [1, "-5"]},
                            {"metric": {"namespace": "p", "pod": "p1", "container": "c2"}, "value": [1, "not-num"]},
                            {"metric": {"namespace": "p"}, "value": [1, "5"]}
                        ]
                    }
                }))
            }),
        )
        .route(
            "/perm-400/telemetry/kubernetes-cost/ingest",
            post(|| async { (StatusCode::BAD_REQUEST, "bad payload") }),
        )
        .route(
            "/always-503/telemetry/kubernetes-cost/ingest",
            post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "overloaded") }),
        )
        .route(
            "/flaky/telemetry/kubernetes-cost/ingest",
            post(move || {
                let c = Arc::clone(&retry_clone);
                async move {
                    let mut g = c.lock();
                    *g += 1;
                    if *g == 1 {
                        (StatusCode::SERVICE_UNAVAILABLE, "retry me")
                    } else {
                        (StatusCode::OK, "ok")
                    }
                }
            }),
        );

    let base = format!("http://{}", serve(app).await?);
    let http = build_http_client(None, Duration::from_secs(5), true)?;
    let ws = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")?.with_timezone(&Utc);
    let we = DateTime::parse_from_rfc3339("2026-01-01T01:00:00Z")?.with_timezone(&Utc);

    // Kubecost detection
    let mut kc = CostEngineClient::new(&base, None, false, http.clone());
    assert_eq!(kc.engine_kind(), None);
    assert_eq!(kc.detected_path(), None);
    let allocs = kc.fetch_allocations(ws, we).await?;
    assert_eq!(allocs.len(), 1);
    assert_eq!(kc.engine_kind(), Some("Kubecost"));
    assert_eq!(kc.detected_path(), Some("/model/allocation"));
    // Later windows go straight to the detected path.
    assert_eq!(kc.fetch_allocations(ws, we).await?.len(), 1);
    assert_eq!(kc.detected_path(), Some("/model/allocation"));

    // CostEngineClient error paths (500, no data, all-404)
    let mut err500 = CostEngineClient::new(format!("{base}/bad-500"), None, true, http.clone());
    assert!(err500.fetch_allocations(ws, we).await.is_err());
    let mut no_data = CostEngineClient::new(
        format!("{base}/no-data"),
        Some("/allocation".to_string()),
        true,
        http.clone(),
    );
    assert!(no_data.fetch_allocations(ws, we).await.is_err());
    let mut all404 =
        CostEngineClient::new(format!("{base}/missing-root"), None, true, http.clone());
    assert!(all404.fetch_allocations(ws, we).await.is_err());

    // Prometheus error/edge paths never panic and return empty maps
    assert!(
        fetch_prometheus_memory_peaks(&http, "not a url", "c", ws, we)
            .await
            .is_empty()
    );
    assert!(
        fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-err"), "c", ws, we)
            .await
            .is_empty()
    );
    assert!(
        fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-fail"), "c", ws, we)
            .await
            .is_empty()
    );
    assert!(
        fetch_prometheus_memory_peaks(&http, &format!("{base}/prom-neg"), "c", ws, we)
            .await
            .is_empty()
    );
    assert!(
        fetch_prometheus_memory_peaks(&http, "http://127.0.0.1:1", "c", ws, we)
            .await
            .is_empty()
    );

    // CostShipper permanent 400, retry-and-succeed, retries-exhausted 503, transport failure
    let perm = CostShipper::new(
        format!("{base}/perm-400"),
        "c",
        "USD",
        "k",
        10,
        1,
        http.clone(),
    )
    .with_base_retry_delay(Duration::from_millis(1));
    assert!(perm.ship(vec![base_row.clone()], None, true).await.is_err());

    let flaky = CostShipper::new(
        format!("{base}/flaky"),
        "c",
        "USD",
        "k",
        10,
        2,
        http.clone(),
    )
    .with_base_retry_delay(Duration::from_millis(1));
    assert!(flaky.ship(vec![base_row.clone()], None, true).await.is_ok());

    let exhausted = CostShipper::new(
        format!("{base}/always-503"),
        "c",
        "USD",
        "k",
        10,
        1,
        http.clone(),
    )
    .with_base_retry_delay(Duration::from_millis(1));
    assert!(exhausted
        .ship(vec![base_row.clone()], None, false)
        .await
        .is_err());

    let transport = CostShipper::new("http://127.0.0.1:1", "c", "USD", "k", 10, 1, http)
        .with_base_retry_delay(Duration::from_millis(1));
    assert!(transport.ship(vec![base_row], None, false).await.is_err());
    Ok(())
}

#[test]
fn k8s_cost_secrets_are_redacted_in_debug() -> Result<(), Box<dyn std::error::Error>> {
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", "https://oneuptime.example.com"),
        ("ONEUPTIME_INGESTION_KEY", "k8s-cost-secret-key-999"),
        ("CLUSTER_NAME", "prod-cluster"),
        ("COST_ENGINE_URL", "http://opencost.svc:9003"),
    ]);
    let cfg = K8sCostConfig::from_env(&env)?;
    let cfg_dbg = format!("{cfg:?}");
    assert!(cfg_dbg.contains("[REDACTED]"));
    assert!(!cfg_dbg.contains("k8s-cost-secret-key-999"));

    let http = build_http_client(None, Duration::from_secs(5), true)?;
    let shipper = CostShipper::new(
        "https://oneuptime.example.com",
        "prod-cluster",
        "USD",
        "shipper-secret-tok-888",
        100,
        3,
        http,
    );
    let shipper_dbg = format!("{shipper:?}");
    assert!(shipper_dbg.contains("[REDACTED]"));
    assert!(!shipper_dbg.contains("shipper-secret-tok-888"));
    Ok(())
}

#[test]
fn issue_14471_cost_discovery_window_hold_corrections_and_503_health() -> TestResult {
    // 1. Auto/preferExisting/rateCard/health settings are parsed from env.
    let env = EnvSource::from_pairs([
        ("ONEUPTIME_URL", "https://oneuptime.example"),
        ("ONEUPTIME_INGESTION_KEY", "k"),
        ("CLUSTER_NAME", "prod"),
        ("COST_ENGINE_URL", "auto"),
        ("COST_PREFER_EXISTING_ENGINE", "true"),
        ("COST_ENGINE_RATE_CARD", "aws-cur"),
        ("COST_PROMETHEUS_BUNDLED", "true"),
        ("COST_ENGINE_REDISCOVERY_SECONDS", "1800"),
        ("COST_ENGINE_FAILURES_BEFORE_REDISCOVERY", "2"),
        ("HEALTH_MAX_POLL_FAILURES", "4"),
        ("HEALTH_STALE_WINDOWS", "5"),
    ]);
    let cfg = K8sCostConfig::from_env(&env)?;
    assert!(cfg.is_auto_engine());
    assert!(cfg.prefer_existing_engine);
    assert_eq!(cfg.rate_card.as_deref(), Some("aws-cur"));
    assert!(cfg.prometheus_bundled);
    assert_eq!(cfg.rediscovery_seconds, 1800);
    assert_eq!(cfg.failures_before_rediscovery, 2);
    assert_eq!(cfg.health_max_poll_failures, 4);
    assert_eq!(cfg.health_stale_windows, 5);

    // 2. Service discovery ignores OneUptime bundled OpenCost and ranks Kubecost before OpenCost.
    let services = json!({
        "items": [
            {
                "metadata": {
                    "namespace": "oneuptime",
                    "name": "oneuptime-opencost",
                    "labels": { "app.kubernetes.io/part-of": "oneuptime", "app": "opencost" }
                },
                "spec": { "ports": [{ "port": 9003 }] }
            },
            {
                "metadata": {
                    "namespace": "opencost",
                    "name": "opencost",
                    "labels": { "app.kubernetes.io/name": "opencost" }
                },
                "spec": { "ports": [{ "port": 9003 }] }
            },
            {
                "metadata": {
                    "namespace": "kubecost",
                    "name": "kubecost-cost-analyzer",
                    "labels": { "app.kubernetes.io/name": "cost-analyzer" }
                },
                "spec": { "ports": [{ "port": 9090 }, { "port": 9003 }] }
            }
        ]
    });
    let found = discover_cost_engine_candidates(&services);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].engine, "Kubecost");
    assert_eq!(found[0].service, "kubecost/kubecost-cost-analyzer");
    assert_eq!(
        found[0].base_url,
        "http://kubecost-cost-analyzer.kubecost.svc.cluster.local:9090"
    );
    assert_eq!(found[1].engine, "OpenCost");
    assert_eq!(found[1].service, "opencost/opencost");

    // 3. Scrape target group is built cleanly for /scrape-targets.
    let target = scrape_target_from_metrics_url(
        "http://kubecost-cost-analyzer.kubecost.svc.cluster.local:9003/metrics",
        "Kubecost",
    )
    .ok_or("target group builds")?;
    assert_eq!(
        target.targets,
        vec!["kubecost-cost-analyzer.kubecost.svc.cluster.local:9003"]
    );
    assert_eq!(
        target.labels.get("__metrics_path__").map(String::as_str),
        Some("/metrics")
    );

    // 4. Kubecost incomplete hour is held until full (or 3h hold cap).
    let we = utc("2026-06-01T12:00:00Z")?;
    let partial_alloc = vec![EngineAllocation {
        name: Some("api".to_string()),
        window: Some(EngineWindow {
            start: Some("2026-06-01T11:00:00Z".to_string()),
            end: Some("2026-06-01T11:20:00Z".to_string()),
        }),
        ..EngineAllocation::default()
    }];
    assert!(!is_kubecost_window_complete(
        &partial_alloc,
        we,
        None,
        utc("2026-06-01T12:05:00Z")?,
        KUBECOST_INCOMPLETE_MAX_HOLD,
    ));
    // Released after 3h cap even if still partial.
    assert!(is_kubecost_window_complete(
        &partial_alloc,
        we,
        None,
        utc("2026-06-01T15:05:00Z")?,
        KUBECOST_INCOMPLETE_MAX_HOLD,
    ));
    let full_alloc = vec![EngineAllocation {
        name: Some("api".to_string()),
        window: Some(EngineWindow {
            start: Some("2026-06-01T11:00:00Z".to_string()),
            end: Some("2026-06-01T12:00:00Z".to_string()),
        }),
        ..EngineAllocation::default()
    }];
    assert!(is_kubecost_window_complete(
        &full_alloc,
        we,
        Some(utc("2026-06-01T12:01:00Z")?),
        utc("2026-06-01T12:05:00Z")?,
        KUBECOST_INCOMPLETE_MAX_HOLD,
    ));

    // 5. CorrectionTracker schedules 36h / 47h / 96h re-reads and counts changed windows.
    let mut tracker = CorrectionTracker::default();
    let w_end = utc("2026-06-01T12:00:00Z")?.timestamp_millis();
    let w_start = w_end - HOUR_MS;
    tracker.record_shipped(w_start, w_end, "fp-initial".to_string());
    assert!(tracker.due_windows(w_end + 10 * HOUR_MS, 12).is_empty());
    assert_eq!(tracker.due_windows(w_end + 36 * HOUR_MS, 12).len(), 1);
    assert!(tracker.record_checked(w_end, "fp-reconciled".to_string()));
    assert_eq!(tracker.health_summary().windows_corrected, 1);
    assert_eq!(tracker.health_summary().windows_to_read_again, 1);

    // 6. Real 503 health assessment triggers on repeated poll failures or stale windows.
    let (ok, reasons) = assess_cost_health(CostHealthInput {
        consecutive_poll_failures: 3,
        consecutive_ship_failures: 0,
        max_poll_failures: 3,
        last_shipped_end_ms: Some(w_end),
        latest_closed_end_ms: w_end,
        window_ms: HOUR_MS,
        stale_windows: 3,
        started_at_ms: w_end - HOUR_MS,
        now_ms: w_end,
        last_poll_error: Some("engine down"),
        last_ship_error: None,
    });
    assert!(!ok);
    assert!(reasons.iter().any(|r| r.contains("3 consecutive times")));

    let (ok_stale, stale_reasons) = assess_cost_health(CostHealthInput {
        consecutive_poll_failures: 0,
        consecutive_ship_failures: 0,
        max_poll_failures: 3,
        last_shipped_end_ms: Some(w_end - 4 * HOUR_MS),
        latest_closed_end_ms: w_end,
        window_ms: HOUR_MS,
        stale_windows: 3,
        started_at_ms: w_end - 5 * HOUR_MS,
        now_ms: w_end,
        last_poll_error: None,
        last_ship_error: None,
    });
    assert!(!ok_stale);
    assert!(stale_reasons.iter().any(|r| r.contains("stale")));
    Ok(())
}
