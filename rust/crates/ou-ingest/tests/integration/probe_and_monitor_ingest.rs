use axum::body::{Body, Bytes};
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use chrono::Utc;
use flate2::write::GzEncoder;
use flate2::Compression;
use futures::stream;
use http_body_util::BodyExt;
use ou_blob::{BlobBackendConfig, BlobStore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_domain_core::probe_valkey::read_probe_key_refusal;
use ou_http_kit::{sign_oneuptime_webhook, CLUSTER_KEY_HEADER};
use ou_ingest::auth::TelemetryState;
use ou_ingest::build_combined_router;
use ou_ingest::monitor_ingest::{
    self, recognize_webhook_verification, sanitize_incoming_headers, IncomingRequestMonitorPolicy,
    MonitorIngestState, ServerMonitorRecord, VerificationAnswer, VerificationProvider,
    INCOMING_REQUEST_SECRET_MISSING_MESSAGE, INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE,
    INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE, REDACTED_VALUE,
};
use ou_ingest::probe_heartbeat::ProbeHeartbeatStores;
use ou_ingest::probe_ingest::{
    self, parse_probe_report_opening, read_probe_key_headers, ProbeIngestState, ProbeRecord,
    ProbeSchedulingLane, ProbeSchedulingLimiter, INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE,
    MAX_NETWORK_FLOW_RECORDS, PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE,
    UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE, UNREADABLE_SYSLOG_BATCH_MESSAGE,
    WRONG_PROBE_ID_OR_KEY_MESSAGE, WRONG_PROBE_KEYS_MESSAGE,
};
use ou_ingest::probe_scheduling::KeyedLimits;
use ou_ingest::session_replay::{SessionReplayChunkStorage, SessionReplayState};
use ou_ingest::source_maps::SourceMapState;
use ou_ingest::wire::hmac_sha256_hex;
use ou_ingest::wire::sha256_hex;
use ou_model_hooks::resource_defaults::probe_key_reset_cache_key;
use ou_monitor::criteria::judge_incoming_request_filter;
use ou_monitor::incoming_request::IncomingRequestJobData;
use ou_monitor::incoming_signature::{sign, SignatureScheme};
use ou_monitor::probe_extras::ProbeSchedulingMetrics;
use ou_monitor::server_process_watch::WatchedProcesses;
use ou_security::request_body::BodyRefusal;
use ou_security::{ClientIpResolver, ClusterKeyAuthorization};
use serde_json::{json, Value};
use std::io::Write;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn send(
    app: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, axum::http::HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
    Ok((status, headers, bytes))
}

#[test]
fn the_scheduling_view_reads_the_lanes_of_a_limiter_given_after_it() {
    let (state, _jobs, _buf) = ProbeIngestState::in_memory();
    let state = state
        .with_scheduling_metrics(ProbeSchedulingMetrics::new("replica:1"))
        .with_scheduling_limiter(ProbeSchedulingLimiter::new(3, 4, 2));
    let slots = |lane: &str| {
        state
            .scheduling_metrics
            .lane_state(lane)
            .max_concurrent_requests
    };
    assert_eq!(
        ["work", "monitor-list", "network-devices", "monitor-tests"].map(slots),
        [3, 4, 3, 2]
    );
}

#[tokio::test]
async fn the_requests_running_and_waiting_in_each_lane_are_read_as_oneuptime_s_own_metrics(
) -> Result<(), Box<dyn std::error::Error>> {
    use ou_runtime::app_metrics::probe;
    let (state, _jobs, _buf) = ProbeIngestState::in_memory();
    let state = state.with_scheduling_limiter(ProbeSchedulingLimiter::new(1, 1, 1));
    let held = state
        .scheduling_limiter
        .try_acquire(ProbeSchedulingLane::MonitorTest)
        .ok_or("expected slot")?;
    let lanes = |values: [f64; 4]| {
        ["work", "monitor-list", "network-devices", "monitor-tests"]
            .iter()
            .zip(values)
            .map(|(lane, value)| (value, vec![("lane".to_string(), (*lane).to_string())]))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        probe::SCHEDULING_RUNNING.read_now(),
        lanes([0.0, 0.0, 0.0, 1.0])
    );
    // A request that finds the lane full waits for its slot, in the lane's queue.
    let limiter = Arc::clone(&state.scheduling_limiter);
    let waiting = tokio::spawn(async move {
        limiter
            .acquire(ProbeSchedulingLane::MonitorTest, "probe-1")
            .await
    });
    for _ in 0..200 {
        if state
            .scheduling_limiter
            .waiting_count(ProbeSchedulingLane::MonitorTest)
            == 1
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(
        probe::SCHEDULING_WAITING.read_now(),
        lanes([0.0, 0.0, 0.0, 1.0])
    );
    drop(held);
    let slot = waiting.await??;
    assert_eq!(
        probe::SCHEDULING_WAITING.read_now(),
        lanes([0.0, 0.0, 0.0, 0.0])
    );
    drop(slot);
    assert_eq!(
        probe::SCHEDULING_RUNNING.read_now(),
        lanes([0.0, 0.0, 0.0, 0.0])
    );
    Ok(())
}

#[tokio::test]
async fn probe_auth_3_modes_anti_enumeration_brute_force_throttled_last_alive_and_scheduling(
) -> TestResult {
    // Mode 3 opening-bytes JSON parser (both field orders, escapes, unicode, rejects extra first key / control char)
    let open1 = br#"{"probeKey":"pk-\"1\"\\\/","probeId":"pid-\u0031","hugeData":[1,2,3"#;
    let creds1 = parse_probe_report_opening(open1).ok_or("parse opening 1")?;
    assert_eq!(creds1.probe_key, "pk-\"1\"\\/");
    assert_eq!(creds1.probe_id, "pid-1");

    let open2 = b"  { \n \"probeId\" : \"id2\" , \"probeKey\" : \"k\t\n\" } ";
    assert!(parse_probe_report_opening(open2).is_none()); // unescaped control char
    let open3 = b"{\"probeId\":\"id3\",\"probeKey\":\"k\\b\\f\\n\\r\\t\"}";
    let creds3 = parse_probe_report_opening(open3).ok_or("parse opening 3")?;
    assert_eq!(creds3.probe_id, "id3");
    assert!(parse_probe_report_opening(b"{\"other\":\"x\",\"probeId\":\"a\"}").is_none());
    assert!(parse_probe_report_opening(b"[]").is_none());

    // Mode 2 URI-encoded headers
    let mut hmap = axum::http::HeaderMap::new();
    assert!(read_probe_key_headers(&hmap).is_none());
    hmap.insert(
        "x-oneuptime-probe-id",
        axum::http::HeaderValue::from_static("probe-1"),
    );
    hmap.insert(
        "x-oneuptime-probe-key",
        axum::http::HeaderValue::from_static("my%2Bkey%2F1%3D"),
    );
    assert_eq!(
        read_probe_key_headers(&hmap),
        Some((Some("probe-1".to_string()), Some("my+key/1=".to_string())))
    );

    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    // One slot a lane, and no queue: a request that finds the slot taken is answered busy
    // at once.
    let one_slot = KeyedLimits {
        max_running: 1,
        max_running_per_key: 1,
        max_waiting: 0,
        max_waiting_per_key: 0,
        max_wait: Duration::from_secs(5),
    };
    let state = state.with_scheduling_limiter(ProbeSchedulingLimiter::with_limits(
        one_slot, one_slot, one_slot, one_slot,
    ));
    let _ = format!("{state:?}");
    state.register_probe(ProbeRecord {
        id: "probe-1".to_string(),
        key: "real-random-probe-key-999".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "EU-West".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let app = probe_ingest::router(state.clone());

    // Anti-enumeration: unknown probeId and wrong probeKey return IDENTICAL 400 message!
    let (st_unk, _, b_unk) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/alive")
            .body(Body::from(
                r#"{"probeId":"does-not-exist","probeKey":"some-random-key-123"}"#,
            ))?,
    )
    .await?;
    let (st_wrong, _, b_wrong) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/alive")
            .body(Body::from(
                r#"{"probeId":"probe-1","probeKey":"wrong-random-key-123"}"#,
            ))?,
    )
    .await?;
    assert_eq!(st_unk, StatusCode::BAD_REQUEST);
    assert_eq!(st_wrong, StatusCode::BAD_REQUEST);
    assert_eq!(b_unk, b_wrong);
    assert_eq!(
        serde_json::from_slice::<Value>(&b_wrong)?["message"],
        WRONG_PROBE_ID_OR_KEY_MESSAGE
    );

    // Placeholder / shipped secret refused even if probe had it
    let (st_ship, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/alive")
            .body(Body::from(r#"{"probeId":"probe-1","probeKey":"secret"}"#))?,
    )
    .await?;
    assert_eq!(st_ship, StatusCode::BAD_REQUEST);

    // Node's WrongComponentKeyLimit: different wrong keys are counted for the probe, the same
    // wrong key sent again is one key, a private network address is never counted, and the
    // 11th different wrong key is refused 429 + Retry-After, the right key too, from that
    // address alone.
    let counted = "5f0c4b1e-2a3d-4c5b-8e9f-0a1b2c3d4e5f";
    state.register_probe(ProbeRecord {
        id: counted.to_string(),
        key: "counted-probe-key-123".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "Counted".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let alive_from = |client: &str, key: &str| {
        Request::builder()
            .method(Method::POST)
            .uri("/alive")
            .header("x-forwarded-for", client)
            .body(Body::from(
                json!({ "probeId": counted, "probeKey": key }).to_string(),
            ))
    };
    for i in 0..15 {
        let (st, _, _) = send(&app, alive_from("10.0.0.1", &format!("guess-{i}"))?).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    for _ in 0..8 {
        let (st, _, _) = send(&app, alive_from("198.51.100.2", "same-old-stale-key")?).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }
    for i in 0..9 {
        let key = format!("guess-{i}-unique");
        let (st, _, _) = send(&app, alive_from("198.51.100.2", &key)?).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "different wrong key {i}");
    }
    for key in ["guess-9-unique", "counted-probe-key-123"] {
        let (st, hdrs, body) = send(&app, alive_from("198.51.100.2", key)?).await?;
        assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
        assert!(hdrs.get("retry-after").is_some());
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?["message"],
            WRONG_PROBE_KEYS_MESSAGE
        );
    }
    let (st, _, _) = send(&app, alive_from("198.51.100.3", "counted-probe-key-123")?).await?;
    assert_eq!(st, StatusCode::OK);

    // Throttled fire-and-forget lastAlive (2 requests within 30s -> only 1 write!)
    for _ in 0..2 {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe-ingest/alive")
                .body(Body::from(
                    r#"{"probeId":"probe-1","probeKey":"real-random-probe-key-999"}"#,
                ))?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    assert_eq!(
        state.last_alive_write_count.lock().get("probe-1").copied(),
        Some(1)
    );

    // Collection auth Mode 2 (headers) & Mode 3 (opening bytes BEFORE parsing rest)
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe/host/collection")
            .header("x-oneuptime-probe-id", "probe-1")
            .header("x-oneuptime-probe-key", "real-random-probe-key-999")
            .body(Body::from(r#"{"hosts":[]}"#))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // Mode 3 opening bytes auth works without headers
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/ingestor/probe/vmware/collection")
            .body(Body::from(
                r#"{"probeKey":"real-random-probe-key-999","probeId":"probe-1","vms":[]}"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Mode 3 rejects body without opening credentials even if malformed tail
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/openstack/collection")
                .body(Body::from(r#"{"data":"huge"}"#))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // ProbeSchedulingLimiter busy behavior: `retryWhenBusy` -> 429 + Retry-After, else an empty 200 list
    let held_slot = state
        .scheduling_limiter
        .try_acquire(ProbeSchedulingLane::MonitorList)
        .ok_or("expected slot")?;
    assert_eq!(
        state
            .scheduling_limiter
            .active_count(ProbeSchedulingLane::MonitorList),
        1
    );

    let (st_busy_429, hdrs_busy, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/monitor/list")
            .body(Body::from(
                r#"{"probeId":"probe-1","probeKey":"real-random-probe-key-999","probeCapabilities":["retryWhenBusy"]}"#,
            ))?,
    )
    .await?;
    assert_eq!(st_busy_429, StatusCode::TOO_MANY_REQUESTS);
    assert!(hdrs_busy.get("retry-after").is_some());

    let (st_busy_empty, _, b_empty) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/monitor/list")
            .body(Body::from(
                r#"{"probeId":"probe-1","probeKey":"real-random-probe-key-999"}"#,
            ))?,
    )
    .await?;
    assert_eq!(st_busy_empty, StatusCode::OK);
    // Node answers a busy lane with an empty list (`sendEntityArrayResponse`).
    assert_eq!(
        serde_json::from_slice::<Value>(&b_empty)?,
        json!({"data": [], "count": 0, "skip": 0, "limit": 10})
    );
    // Each busy answer is counted in OneUptime's own metrics, by lane and reason.
    assert_eq!(
        ou_runtime::app_metrics::probe::SCHEDULING_REFUSED_COUNT
            .sum_of(&[("lane", "monitor-list"), ("reason", "queue-full")]),
        2.0
    );
    drop(held_slot);
    assert_eq!(jobs.snapshot().len(), 2);
    Ok(())
}

#[tokio::test]
async fn probe_all_19_route_groups_queue_503_and_incoming_email() -> TestResult {
    let (state, jobs, buffer) = ProbeIngestState::in_memory();
    state.set_register_probe_key(Some("install-reg-key-random-888".to_string()));
    state.register_probe(ProbeRecord {
        id: "probe-1".to_string(),
        key: "probe-secret-888".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "US-East".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let app = probe_ingest::router(state.clone());

    // 1. Register (new + duplicate idempotent + bad register key + shipped probeKey)
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/register")
            .body(Body::from(
                r#"{"registerProbeKey":"install-reg-key-random-888","probeKey":"global-key-random-1","probeName":"Global-1"}"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let reg_id = serde_json::from_slice::<Value>(&b)?["_id"]
        .as_str()
        .ok_or("missing _id")?
        .to_string();
    assert!(!reg_id.is_empty());

    // Re-register returns same ID
    let (st2, _, b2) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/register")
            .body(Body::from(
                r#"{"registerProbeKey":"install-reg-key-random-888","probeKey":"global-key-random-1","probeName":"Global-1"}"#,
            ))?,
    )
    .await?;
    assert_eq!(st2, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b2)?["_id"], reg_id);

    // Shipped probeKey refused
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/register")
                .body(Body::from(
                    r#"{"registerProbeKey":"install-reg-key-random-888","probeKey":"secret"}"#,
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    let auth_body = |extra: Value| -> String {
        let mut obj = extra.as_object().cloned().unwrap_or_default();
        obj.insert("probeId".to_string(), json!("probe-1"));
        obj.insert("probeKey".to_string(), json!("probe-secret-888"));
        Value::Object(obj).to_string()
    };

    // Exercise ALL remaining ProbeIngest routes across /probe-ingest, /ingestor, and /
    for (uri, payload) in [
        ("/probe/pending-work", auth_body(json!({}))),
        (
            "/probe/status-report/offline",
            auth_body(json!({"statusReport": {"reason": "timeout"}})),
        ),
        (
            "/probe/response/ingest",
            auth_body(json!({"probeMonitorResponse": {"monitorId": "m1"}})),
        ),
        (
            "/probe/snmp-trap",
            auth_body(json!({"snmpTrap": {"oid": "1.3.6"}})),
        ),
        (
            "/probe/snmp-trap/batch",
            auth_body(json!({"snmpTraps": [{"oid": "1.3.6"}]})),
        ),
        (
            "/probe/response/monitor-test-ingest/test-42",
            auth_body(json!({"ok": true})),
        ),
        ("/metrics/queue-size", auth_body(json!({}))),
        ("/monitor/pending-count", auth_body(json!({}))),
        ("/monitor/list", auth_body(json!({}))),
        ("/monitor-test/list", auth_body(json!({}))),
        ("/probe/network-device/list", auth_body(json!({}))),
        (
            "/probe/network-device/response/ingest",
            auth_body(json!({"deviceId": "d1"})),
        ),
        (
            "/probe/network-device/response/ingest-batch",
            auth_body(json!({"responses": [{"deviceId": "d1"}]})),
        ),
        (
            "/probe/network-device-diagnostic/list",
            auth_body(json!({})),
        ),
        (
            "/probe/network-device-diagnostic/response/ingest",
            auth_body(json!({"diagId": "dg1"})),
        ),
        ("/probe/discovery-scan/list", auth_body(json!({}))),
        (
            "/probe/discovery-scan/result",
            auth_body(json!({"scanId": "sc1"})),
        ),
        (
            "/probe/packet-capture/capability",
            auth_body(json!({
                "packetCaptureCapability": {
                    "isEnabled": true,
                    "isToolAvailable": true,
                    "interfaces": [{ "name": "eth0", "addresses": [] }]
                }
            })),
        ),
        ("/probe/packet-capture/list", auth_body(json!({}))),
        (
            "/probe/packet-capture/response/ingest",
            auth_body(json!({
                "packetCaptureId": "33333333-3333-4333-8333-333333333333",
                "status": "Failed",
                "statusMessage": "stopped"
            })),
        ),
        ("/probe/snmp-trap/receiver", auth_body(json!({}))),
        ("/probe/host/work", auth_body(json!({}))),
        ("/probe/host/test", auth_body(json!({"ok": true}))),
        ("/probe/vmware/work", auth_body(json!({}))),
        ("/probe/vmware/test", auth_body(json!({"ok": true}))),
        ("/probe/xcp-ng/work", auth_body(json!({}))),
        (
            "/probe/xcp-ng/collection",
            r#"{"probeKey":"probe-secret-888","probeId":"probe-1","hosts":[]}"#.to_string(),
        ),
        ("/probe/xcp-ng/test", auth_body(json!({"ok": true}))),
        ("/probe/storage-array/work", auth_body(json!({}))),
        (
            "/probe/storage-array/collection",
            r#"{"probeKey":"probe-secret-888","probeId":"probe-1","arrays":[]}"#.to_string(),
        ),
        ("/probe/storage-array/test", auth_body(json!({"ok": true}))),
        ("/probe/openstack/work", auth_body(json!({}))),
        ("/probe/openstack/test", auth_body(json!({"ok": true}))),
        ("/probe/openstack/checks/work", auth_body(json!({}))),
        (
            "/probe/openstack/checks/report",
            auth_body(json!({"checks": []})),
        ),
        ("/probe/data-security/work", auth_body(json!({}))),
        (
            "/probe/data-security/result",
            auth_body(json!({"findings": []})),
        ),
        ("/probe/data-observability/work", auth_body(json!({}))),
        (
            "/probe/data-observability/result",
            auth_body(json!({"tables": []})),
        ),
    ] {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri(uri)
                .body(Body::from(payload))?,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "route failed: {uri}");
    }

    // Gzip batch ingest (max 200)
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(auth_body(json!({"probeMonitorResponses": [{"m": 1}, {"m": 2}]})).as_bytes())?;
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/ingestor/probe/response/ingest-batch")
            .header("content-encoding", "gzip")
            .body(Body::from(gz.finish()?))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?,
        json!({ "result": "processing", "accepted": 2 })
    );
    // A probe's checks go to the worker's MonitorIngest queue, as the job
    // ou-monitor runs, tried as often as Node's MonitorIngest queue tries one.
    let checks: Vec<ou_jobs::EnqueueJob> = jobs
        .snapshot()
        .into_iter()
        .filter(|job| job.queue == "MonitorIngest")
        .collect();
    assert_eq!(checks.len(), 3);
    for job in &checks {
        assert_eq!(job.payload["jobName"], "probe-ingest");
        assert_eq!(job.payload["isScheduledRun"], false);
        assert!(job.payload["dueAt"].is_string());
        assert_eq!(job.payload["data"]["probeId"], "probe-1");
        assert!(job.payload["data"]["probeMonitorResponse"].is_object());
        assert_eq!(job.max_attempts, 3);
    }
    assert!(jobs
        .snapshot()
        .iter()
        .all(|job| job.queue != "probe-ingest"));

    // > 200 items rejected with 400
    let too_many: Vec<Value> = (0..201).map(|i| json!({"i": i})).collect();
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/response/ingest-batch")
                .body(Body::from(auth_body(
                    json!({"probeMonitorResponses": too_many})
                )))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // NetworkFlow (sync -> NetworkFlowV1); Syslog, which an ingest with no database and no
    // telemetry ingest cannot file under its devices' services, is refused as not stored
    // (`probe_syslog_filed_and_read` stores it).
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/network-flow")
                .body(Body::from(auth_body(
                    json!({"flowRecords": [{"srcIp": "10.0.0.1", "bytes": 1024}]})
                )))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(buffer.rows_for_table("NetworkFlowV1").len(), 1);

    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/syslog")
                .body(Body::from(auth_body(
                    json!({"syslogMessages": ["<134>1 2026-03-01T00:00:00Z sw1 bgp - - - neighbor up"]})
                )))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert!(buffer.rows_for_table("LogItemV3").is_empty());

    // Queue failure returns 503 + Retry-After: 5 (never premature 200!)
    jobs.set_fail_enqueue(true);
    let (st503, hdrs503, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe/response/ingest")
            .body(Body::from(auth_body(
                json!({"probeMonitorResponse": {"monitorId": "m1"}}),
            )))?,
    )
    .await?;
    assert_eq!(st503, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        hdrs503.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    jobs.set_fail_enqueue(false);

    // IncomingEmail: ONLY under /probe-ingest and / (NOT /ingestor!)
    // 1) Unconfigured domain -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/my-secret")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // 2) Configured domain, missing/shipped secret -> 503
    state.set_inbound_email(
        Some("inbound.oneuptime.com".to_string()),
        Some("secret".to_string()),
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/secret")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    // 3) Real secret configured -> wrong secret 403, /ingestor -> 404, valid -> 200
    state.set_inbound_email(
        Some("inbound.oneuptime.com".to_string()),
        Some("real-email-webhook-secret-xyz".to_string()),
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/wrong")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/ingestor/incoming-email/sendgrid/real-email-webhook-secret-xyz")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::NOT_FOUND
    );

    let sg_mp = concat!(
        "--sg\r\nContent-Disposition: form-data; name=\"from\"\r\n\r\nalerts@aws.com\r\n",
        "--sg\r\nContent-Disposition: form-data; name=\"to\"\r\n\r\nMonitor <monitor-abc@inbound.oneuptime.com>\r\n",
        "--sg\r\nContent-Disposition: form-data; name=\"subject\"\r\n\r\nCPU High\r\n",
        "--sg\r\nContent-Disposition: form-data; name=\"text\"\r\n\r\nAlarm fired\r\n--sg--\r\n"
    );
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe-ingest/incoming-email/sendgrid/real-email-webhook-secret-xyz")
            .header("content-type", "multipart/form-data; boundary=sg")
            .body(Body::from(sg_mp))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(serde_json::from_slice::<Value>(&b)?["status"], "accepted");
    Ok(())
}

#[tokio::test]
async fn server_monitor_and_incoming_request_ingest_with_all_5_handshakes_and_sanitization(
) -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_server_monitor(ServerMonitorRecord {
        monitor_id: "sm-1".to_string(),
        secret_key: "sm-secret-123".to_string(),
        watched_processes: WatchedProcesses {
            names: vec!["postgres".to_string(), "nginx".to_string()],
            ..WatchedProcesses::default()
        },
    });
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "ir-open".to_string(),
        secret_key: "open-key".to_string(),
        require_secret: false,
        project_secrets: Vec::new(),
    });
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c5".to_string(),
        secret_key: "sec-key".to_string(),
        require_secret: true,
        project_secrets: vec!["proj-wh-secret-999".to_string()],
    });

    let app = monitor_ingest::router(state.clone());

    // 1. ServerMonitorIngest: verify valid (200) & invalid (400)
    let (st, _, b) = send(
        &app,
        Request::builder()
            .uri("/server-monitor-ingest/server-monitor/secret-key/verify/sm-secret-123")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    // Node's object of what the monitor's process filters name (#12655).
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?,
        json!({"watchedProcesses": {"names": ["postgres", "nginx"], "commands": [], "pids": []}})
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .uri("/server-monitor/secret-key/verify/unknown")
                .body(Body::empty())?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // ServerMonitorIngest POST gzipped with x-oneuptime-agent-version > 128 chars (truncated cleanly)
    let long_ver = "v".repeat(200);
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(br#"{"serverMonitorResponse":{"cpuPercent":15.2}}"#)?;
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/server-monitor/response/ingest/sm-secret-123")
            .header("content-encoding", "gzip")
            .header("x-oneuptime-agent-version", &long_ver)
            .body(Body::from(gz.finish()?))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    let sm_job = jobs.snapshot().pop().ok_or("expected sm job")?;
    assert_eq!(sm_job.queue, "MonitorIngest");
    assert_eq!(sm_job.payload["jobName"], "server-monitor-ingest");
    assert_eq!(
        sm_job.payload["data"]["serverMonitorResponse"]["serverMonitorResponse"]["agentVersion"]
            .as_str()
            .map(str::len),
        Some(128)
    );

    // ServerMonitorIngest 503 + Retry-After: 5 when queue unavailable
    jobs.set_fail_enqueue(true);
    let (st503, hdr503, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/server-monitor/response/ingest/sm-secret-123")
            .body(Body::from(r#"{"serverMonitorResponse":{}}"#))?,
    )
    .await?;
    assert_eq!(st503, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        hdr503.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    jobs.set_fail_enqueue(false);
    jobs.clear();

    // 2. Header sanitization unit check: strips the cluster key under both of its names &
    // X-OneUptime-Secret, hashes secrets, masks signatures
    let mut raw_h = axum::http::HeaderMap::new();
    let key_names = [
        CLUSTER_KEY_HEADER.to_string(),
        ClusterKeyAuthorization::prefixed_header_name(),
    ];
    for name in &key_names {
        raw_h.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes())?,
            axum::http::HeaderValue::from_static("super-cluster"),
        );
    }
    raw_h.insert(
        "x-oneuptime-secret",
        axum::http::HeaderValue::from_static("s1, s2"),
    );
    raw_h.insert(
        "x-oneuptime-signature",
        axum::http::HeaderValue::from_static("t=1,v1=aa"),
    );
    raw_h.insert(
        "x-hub-signature-256",
        axum::http::HeaderValue::from_static("sha256=abc"),
    );
    raw_h.insert("x-custom", axum::http::HeaderValue::from_static("keep-me"));
    let san = sanitize_incoming_headers(&raw_h);
    for name in &key_names {
        assert!(!san.safe_headers.contains_key(name), "{name}");
    }
    assert!(!san.safe_headers.contains_key("x-oneuptime-secret"));
    assert!(!san.safe_headers.contains_key("x-oneuptime-signature"));
    assert_eq!(
        san.safe_headers
            .get("x-hub-signature-256")
            .map(String::as_str),
        Some(REDACTED_VALUE)
    );
    assert_eq!(
        san.safe_headers.get("x-custom").map(String::as_str),
        Some("keep-me")
    );
    assert_eq!(san.presented_secret_hashes.len(), 3); // "s1, s2", "s1", "s2"

    // 3. ALL 5 inline webhook verification handshakes!
    // (a) Azure Event Grid SubscriptionValidationEvent
    let (st, hdrs, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-request/open-key")
            .header("aeg-event-type", "SubscriptionValidation")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"[{"eventType":"Microsoft.EventGrid.SubscriptionValidationEvent","data":{"validationCode":"512d38b6-c7b8-40c8-89fe"}}]"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("x-content-type-options")
            .and_then(|v| v.to_str().ok()),
        Some("nosniff")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["validationResponse"],
        "512d38b6-c7b8-40c8-89fe"
    );

    // (b) Slack url_verification
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-request-ingest/incoming-request/open-key")
            .header("content-type", "application/json")
            .body(Body::from(
                r#"{"type":"url_verification","challenge":"3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P"}"#,
            ))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["challenge"],
        "3eZbrw1aBm2rZgRNFdxV2595E9CY3gmdALWMmHkvFXO7tYXAYM8P"
    );

    // (c) Microsoft Graph ?validationToken= (POST empty body -> text/plain)
    let (st, hdrs, b) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-request/open-key?validationToken=Validation%3A+Testing+reachability")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|c| c.starts_with("text/plain")));
    assert_eq!(std::str::from_utf8(&b)?, "Validation: Testing reachability");

    // (d) Okta GET X-Okta-Verification-Challenge
    let (st, _, b) = send(
        &app,
        Request::builder()
            .method(Method::GET)
            .uri("/incoming-request/open-key")
            .header("x-okta-verification-challenge", "6NWv4uK3PE5_challenge")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&b)?["verification"],
        "6NWv4uK3PE5_challenge"
    );

    // (e) CloudEvents OPTIONS WebHook-Request-Origin -> WebHook-Allowed-Origin (does NOT enqueue!)
    let jobs_before_opt = jobs.snapshot().len();
    // Each request is a job of its own on MonitorIngest, in Node's fields,
    // naming the handshake it answered: none is coalesced away.
    let answered: Vec<Value> = jobs
        .snapshot()
        .iter()
        .map(|job| {
            assert_eq!(job.queue, "MonitorIngest");
            assert_eq!(job.payload["jobName"], "incoming-request-ingest");
            assert_eq!(job.payload["data"]["secretKey"], "open-key");
            assert!(job.payload["data"]["ingestionTimestamp"].is_string());
            assert!(job.payload["data"].get("receivedAt").is_none());
            job.payload["data"]["answeredVerification"].clone()
        })
        .collect();
    assert_eq!(
        answered,
        vec![
            json!("Azure Event Grid"),
            json!("Slack"),
            json!("Microsoft Graph"),
            json!("Okta")
        ]
    );
    // Each handshake is named as Node names it, which the worker reads back.
    for provider in [
        VerificationProvider::AzureEventGrid,
        VerificationProvider::CloudEvents,
        VerificationProvider::Slack,
        VerificationProvider::MicrosoftGraph,
        VerificationProvider::Okta,
    ] {
        assert!(
            ou_monitor::incoming_request::ANSWERED_VERIFICATION_PROVIDERS
                .contains(&provider.as_str())
        );
    }
    let (st, hdrs, _) = send(
        &app,
        Request::builder()
            .method(Method::OPTIONS)
            .uri("/incoming-request/open-key")
            .header("webhook-request-origin", "eventgrid.azure.net")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        hdrs.get("webhook-allowed-origin")
            .and_then(|v| v.to_str().ok()),
        Some("eventgrid.azure.net")
    );
    assert_eq!(
        hdrs.get("webhook-allowed-rate")
            .and_then(|v| v.to_str().ok()),
        Some("*")
    );
    assert_eq!(jobs.snapshot().len(), jobs_before_opt);

    // 4. Edge secret gate: 401 missing/wrong, 429 brute-force, 200 via header, Bearer, GitHub HMAC, Slack HMAC, Stripe/OneUptime timed HMAC
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/sec-key")
                .body(Body::from(r#"{"ok":1}"#))?,
        )
        .await?
        .0,
        StatusCode::UNAUTHORIZED
    );

    // Accepted via X-OneUptime-Secret (and stripped from queued headers!)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/sec-key")
                .header("x-oneuptime-secret", "proj-wh-secret-999")
                .header("content-type", "text/plain")
                .body(Body::from(r#"{"sns":"notification"}"#))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Accepted via GitHub X-Hub-Signature-256 & timed X-OneUptime-Signature & form-urlencoded body
    let gh_body = b"status=up&host=web1";
    let gh_sig = sign_oneuptime_webhook("proj-wh-secret-999", gh_body);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/sec-key")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-hub-signature-256", &gh_sig)
                .body(Body::from(gh_body.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    let timed_sig = sign(
        SignatureScheme::OneUptime,
        "proj-wh-secret-999",
        b"raw payload",
        Some(Utc::now().timestamp()),
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/sec-key")
                .header("x-oneuptime-signature", &timed_sig)
                .body(Body::from("raw payload"))?,
        )
        .await?
        .0,
        StatusCode::OK
    );

    // Node's limit: 10 different wrong secrets from one client in 15
    // minutes, then 429 + Retry-After.
    let mut got_429 = false;
    for i in 0..11 {
        let (st, hdrs, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/sec-key")
                .header("x-forwarded-for", "198.51.100.7")
                .header("x-oneuptime-secret", format!("wrong-secret-{i}"))
                .body(Body::from("{}"))?,
        )
        .await?;
        if st == StatusCode::TOO_MANY_REQUESTS {
            assert_eq!(i, 10);
            assert!(hdrs.get("retry-after").is_some());
            got_429 = true;
            break;
        }
        assert_eq!(st, StatusCode::UNAUTHORIZED);
    }
    assert!(got_429);

    // 5. Combined router smoke test: proves ZERO Axum route conflicts across all 6 modules!
    let (tel_state, tel_store, tel_buf, _, _) = TelemetryState::in_memory();
    let blob = BlobStore::from_config(&BlobBackendConfig::Memory)?;
    let (replay_state, ..) = SessionReplayState::in_memory(
        tel_store.clone(),
        SessionReplayChunkStorage::new(blob, tel_buf, false),
    );
    let sm_state = SourceMapState::new(tel_store);
    let (probe_state, _, _) = ProbeIngestState::in_memory();
    let (mon_state, _) = MonitorIngestState::in_memory();

    let combined = build_combined_router(tel_state, replay_state, sm_state, probe_state, mon_state);
    let (st_h, _, _) = send(
        &combined,
        Request::builder()
            .uri("/services/collector/health")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(st_h, StatusCode::OK);
    Ok(())
}

#[tokio::test]
async fn probe_ingest_edge_cases_limits_and_error_paths() -> TestResult {
    // 1. Opening-bytes parser malformed / edge cases
    assert!(parse_probe_report_opening(br#"{"probeId": "p1" "probeKey": "k1"}"#).is_none());
    assert!(parse_probe_report_opening(br#"{"probeId" "p1", "probeKey": "k1"}"#).is_none());
    assert!(parse_probe_report_opening(br#"{"probeId": "p1", "probeKey": "k1" x}"#).is_none());
    assert!(parse_probe_report_opening(br#"{probeId: "p1", "probeKey": "k1"}"#).is_none());
    assert!(parse_probe_report_opening(br#"{"probeId": "a\zb", "probeKey": "k1"}"#).is_none());
    assert!(parse_probe_report_opening(br#"{"probeId": "unterminated"#).is_none());

    // 2. read_probe_key_headers edge cases (empty / whitespace-encoded headers present -> Some((None, None)))
    let mut empty_h = axum::http::HeaderMap::new();
    empty_h.insert(
        "x-oneuptime-probe-id",
        axum::http::HeaderValue::from_static(""),
    );
    assert_eq!(read_probe_key_headers(&empty_h), Some((None, None)));
    empty_h.insert(
        "x-oneuptime-probe-id",
        axum::http::HeaderValue::from_static("%20%20"),
    );
    assert_eq!(
        read_probe_key_headers(&empty_h),
        Some((Some("  ".to_string()), None))
    );

    // 4. Probe registration error paths & brute-force 429
    let (state, jobs, buf) = ProbeIngestState::in_memory();
    state.register_probe(ProbeRecord {
        id: "p-edge".to_string(),
        key: "real-edge-probe-key".to_string(),
        project_id: Some("proj-edge".to_string()),
        name: "Edge".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let app = probe_ingest::router(state.clone());

    // Unset register key -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/register")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    state.set_register_probe_key(Some("strong-reg-secret-999".to_string()));
    // Invalid JSON -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/register")
                .body(Body::from("not-json"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Empty/shipped registerProbeKey -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/register")
                .body(Body::from(
                    json!({"registerProbeKey": "secret"}).to_string()
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Empty probeKey with valid registerProbeKey -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/register")
                .body(Body::from(
                    json!({"registerProbeKey": "strong-reg-secret-999", "probeKey": "   "})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Ten different wrong registerProbeKeys are refused 400; the 11th and every one after 429.
    for i in 0..26 {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/register")
                .header("x-forwarded-for", "203.0.113.55")
                .body(Body::from(
                    json!({"registerProbeKey": format!("bad-reg-{i}"), "probeKey": "pk-real-1"})
                        .to_string(),
                ))?,
        )
        .await?;
        let expected = if i < 10 {
            StatusCode::BAD_REQUEST
        } else {
            StatusCode::TOO_MANY_REQUESTS
        };
        assert_eq!(st, expected, "wrong registration key {i}");
    }

    // 5. Probe auth error paths (missing key, header auth on JSON, bad gzip, bad JSON, unknown probe)
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/alive")
                .body(Body::from(
                    json!({"probeId": "p-edge", "probeKey": ""}).to_string()
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Header auth on JSON route
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/alive")
                .header("x-oneuptime-probe-id", "p-edge")
                .header("x-oneuptime-probe-key", "real-edge-probe-key")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Invalid gzip & invalid JSON on authorize_json_request and authorize_collection_request
    for uri in ["/alive", "/probe/host/collection"] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("x-oneuptime-probe-id", "p-edge")
                    .header("x-oneuptime-probe-key", "real-edge-probe-key")
                    .header("content-encoding", "gzip")
                    .body(Body::from("not-gzip"))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("x-oneuptime-probe-id", "p-edge")
                    .header("x-oneuptime-probe-key", "real-edge-probe-key")
                    .body(Body::from("not-json"))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }
    // Collection request without headers: bad gzip & bad JSON
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/host/collection")
                .header("content-encoding", "gzip")
                .body(Body::from("bad-gz"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/host/collection")
                .body(Body::from("not-json"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Collection request where opening bytes pass Mode-3 auth, then trailing body is invalid JSON -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/host/collection")
                .body(Body::from(
                    r#"{"probeId":"p-edge","probeKey":"real-edge-probe-key","metrics":[broken"#,
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Oversized gzipped body (> 50 MiB decoded) -> 413 on authorize_json_request & authorize_collection_request
    // for a known probe; a collection with no headers that opens with anything but its probe's id
    // and key is refused at its opening, as Node refuses it, before the rest is inflated.
    let mut gz_51m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_51m.write_all(&vec![b'0'; 50 * 1024 * 1024 + 64])?;
    let gz_51m_bytes = gz_51m.finish()?;
    for (uri, with_hdr, status) in [
        ("/alive", true, StatusCode::PAYLOAD_TOO_LARGE),
        (
            "/probe/host/collection",
            true,
            StatusCode::PAYLOAD_TOO_LARGE,
        ),
        ("/probe/host/collection", false, StatusCode::BAD_REQUEST),
    ] {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-encoding", "gzip");
        if with_hdr {
            req = req
                .header("x-oneuptime-probe-id", "p-edge")
                .header("x-oneuptime-probe-key", "real-edge-probe-key");
        }
        assert_eq!(
            send(&app, req.body(Body::from(gz_51m_bytes.clone()))?)
                .await?
                .0,
            status,
            "{uri} with headers: {with_hdr}"
        );
    }
    // An older probe's collection whose opening names it rightly is read whole, and refused as
    // too large once it inflates past what a collection may be.
    let mut gz_named_51m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_named_51m.write_all(br#"{"probeId":"p-edge","probeKey":"real-edge-probe-key","hosts":""#)?;
    gz_named_51m.write_all(&vec![b'0'; 50 * 1024 * 1024 + 64])?;
    gz_named_51m.write_all(br#""}"#)?;
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/host/collection")
                .header("content-encoding", "gzip")
                .body(Body::from(gz_named_51m.finish()?))?,
        )
        .await?
        .0,
        StatusCode::PAYLOAD_TOO_LARGE
    );

    // Different wrong keys for a probe whose id is no id are never counted: nothing can be
    // let in with it. For a probe with an id, the 11th and every one after are refused.
    let edge_id = "7d3e9a1b-4c5d-4e6f-9a0b-1c2d3e4f5a6b";
    state.register_probe(ProbeRecord {
        id: edge_id.to_string(),
        key: "real-edge-probe-key-2".to_string(),
        project_id: Some("proj-edge".to_string()),
        name: "Edge 2".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    for (probe_id, refused_from) in [("p-edge", usize::MAX), (edge_id, 10)] {
        for i in 0..27 {
            let (st, _, _) = send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri("/alive")
                    .header("x-forwarded-for", "203.0.113.99")
                    .body(Body::from(
                        json!({"probeId": probe_id, "probeKey": format!("wrong-k-{i}")})
                            .to_string(),
                    ))?,
            )
            .await?;
            let expected = if i < refused_from {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::TOO_MANY_REQUESTS
            };
            assert_eq!(st, expected, "{probe_id}: wrong key {i}");
        }
    }

    // 6. Endpoint validation errors (missing required fields, >200 batch, >10000 flows, buffer/queue errors)
    let auth_body = json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key"}).to_string();
    for uri in [
        "/probe/status-report/offline",
        "/probe/response/ingest",
        "/probe/response/ingest-batch",
        "/probe/snmp-trap",
        "/probe/snmp-trap/batch",
        "/probe/network-flow",
        "/probe/syslog",
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .body(Body::from(auth_body.clone()))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST,
            "expected 400 for missing payload on {uri}"
        );
    }

    // Over-cap batches (> 200)
    let over_batch: Vec<Value> = (0..201).map(|i| json!({"id": i})).collect();
    for (uri, field) in [
        ("/probe/response/ingest-batch", "probeMonitorResponses"),
        ("/probe/snmp-trap/batch", "snmpTraps"),
        ("/probe/network-device/response/ingest-batch", "responses"),
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .body(Body::from(
                        json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key", field: over_batch})
                            .to_string(),
                    ))?,
            )
            .await?
            .0,
            StatusCode::BAD_REQUEST
        );
    }

    // Empty testId (%20) -> 400
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/response/monitor-test-ingest/%20")
                .body(Body::from(auth_body.clone()))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Network flow empty array & > 10_000 & buffer failure
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/network-flow")
                .body(Body::from(
                    json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key", "flowRecords": []})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    let too_many_flows: Vec<Value> = vec![json!({"b": 1}); 10_001];
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/network-flow")
                .body(Body::from(
                    json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key", "flowRecords": too_many_flows})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );

    // Syslog with object entries {"raw": ...} & {"message": ...}: read, then refused as not
    // stored by an ingest that cannot file it.
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/probe/syslog")
                .body(Body::from(
                    json!({
                        "probeId": "p-edge",
                        "probeKey": "real-edge-probe-key",
                        "syslogMessages": [
                            {"raw": "<14>Jan  1 00:00:00 h1 app: raw msg"},
                            {"message": "<14>Jan  1 00:00:00 h2 app: obj msg"}
                        ]
                    })
                    .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );

    // Buffer backpressure on network-flow & syslog -> 503 with Retry-After: 5
    buf.set_backpressure(Some(503));
    let (flow_503_status, flow_503_headers, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe/network-flow")
            .body(Body::from(
                json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key", "flowRecords": [{"src": "1.1.1.1"}]})
                    .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(flow_503_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        flow_503_headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );
    let (syslog_503_status, syslog_503_headers, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe/syslog")
            .body(Body::from(
                json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key", "syslogMessages": ["<14>Jan  1 00:00:00 h1 app: fail"]})
                    .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(syslog_503_status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        syslog_503_headers
            .get("retry-after")
            .and_then(|v| v.to_str().ok()),
        Some("5")
    );
    buf.set_backpressure(None);

    // Batch queue failure -> 503
    jobs.set_fail_enqueue(true);
    for (uri, field) in [
        ("/probe/response/ingest-batch", "probeMonitorResponses"),
        ("/probe/snmp-trap/batch", "snmpTraps"),
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .body(Body::from(
                        json!({"probeId": "p-edge", "probeKey": "real-edge-probe-key", field: [{"x": 1}]})
                            .to_string(),
                    ))?,
            )
            .await?
            .0,
            StatusCode::SERVICE_UNAVAILABLE
        );
    }
    jobs.set_fail_enqueue(false);

    // 7. IncomingEmail edge cases: bad multipart, JSON fallback, non-JSON, wrong domain, bare address, 503
    state.set_inbound_email(
        Some("inbound.oneuptime.com".to_string()),
        Some("real-email-secret-edge".to_string()),
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/real-email-secret-edge")
                .header("content-type", "multipart/form-data")
                .body(Body::from("no-boundary"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/real-email-secret-edge")
                .body(Body::from("plain-garbage"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/real-email-secret-edge")
                .body(Body::from(
                    json!({"from": "a@b.com", "to": "nobody@other.example", "subject": "s", "text": "t"})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/real-email-secret-edge")
                .body(Body::from(
                    json!({"from": "a@b.com", "to": "mon-1@inbound.oneuptime.com", "subject": "s", "text": "t"})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    jobs.set_fail_enqueue(true);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-email/sendgrid/real-email-secret-edge")
                .body(Body::from(
                    json!({"from": "a@b.com", "to": "mon-1@inbound.oneuptime.com", "subject": "s", "text": "t"})
                        .to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    Ok(())
}

#[tokio::test]
async fn monitor_ingest_edge_cases_and_negative_handshakes() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_server_monitor(ServerMonitorRecord {
        monitor_id: "sm-edge".to_string(),
        secret_key: "sm-key-edge".to_string(),
        watched_processes: WatchedProcesses {
            names: vec!["redis".to_string()],
            ..WatchedProcesses::default()
        },
    });
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "7c0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c4".to_string(),
        secret_key: "ir-key-edge".to_string(),
        require_secret: true,
        project_secrets: vec!["slack-signing-secret-1".to_string()],
    });
    let app = monitor_ingest::router(state.clone());

    // ServerMonitor error paths: blank secret key, bad gzip, non-object JSON, invalid JSON, existing agentVersion preserved
    assert_eq!(
        send(
            &app,
            Request::builder()
                .uri("/server-monitor/secret-key/verify/%20")
                .body(Body::empty())?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/server-monitor/response/ingest/%20")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/server-monitor/response/ingest/sm-key-edge")
                .header("content-encoding", "gzip")
                .body(Body::from("bad-gz"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/server-monitor/response/ingest/sm-key-edge")
                .body(Body::from("[1,2,3]"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/server-monitor/response/ingest/sm-key-edge")
                .body(Body::from("{broken"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Existing agentVersion inside basicInfrastructureMetrics is NOT overwritten
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/server-monitor/response/ingest/sm-key-edge")
                .header("x-oneuptime-agent-version", "9.9.9")
                .body(Body::from(
                    json!({"basicInfrastructureMetrics": {"agentVersion": "1.2.3"}}).to_string(),
                ))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    assert_eq!(
        jobs.snapshot()[0].payload["data"]["serverMonitorResponse"]["basicInfrastructureMetrics"]
            ["agentVersion"],
        "1.2.3"
    );

    // IncomingRequest error paths: blank key, bad gzip, Bearer secret auth, Slack signature auth, queue 503, brute-force check_blocked
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/%20")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/ir-key-edge")
                .header("content-encoding", "gzip")
                .body(Body::from("not-gz"))?,
        )
        .await?
        .0,
        StatusCode::BAD_REQUEST
    );
    // Authorization: Bearer <secret>
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/ir-key-edge")
                .header("authorization", "Bearer slack-signing-secret-1")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"ok":true}"#))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Slack X-Slack-Signature + X-Slack-Request-Timestamp + non-JSON text body
    let ts = Utc::now().timestamp();
    let slack_body = b"plain non-json text body";
    let base = format!("v0:{ts}:{}", std::str::from_utf8(slack_body)?);
    let slack_sig = format!(
        "v0={}",
        hmac_sha256_hex(b"slack-signing-secret-1", base.as_bytes())
    );
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/ir-key-edge")
                .header("x-slack-request-timestamp", ts.to_string())
                .header("x-slack-signature", slack_sig)
                .header("content-type", "text/plain")
                .body(Body::from(slack_body.as_slice()))?,
        )
        .await?
        .0,
        StatusCode::OK
    );
    // Oversized gzipped body (> 50 MiB decoded) -> 413 on both ServerMonitor & IncomingRequest
    let mut gz_51m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_51m.write_all(&vec![b'0'; 50 * 1024 * 1024 + 64])?;
    let gz_51m_bytes = gz_51m.finish()?;
    for uri in [
        "/server-monitor/response/ingest/sm-key-edge",
        "/incoming-request/ir-key-edge",
    ] {
        assert_eq!(
            send(
                &app,
                Request::builder()
                    .method(Method::POST)
                    .uri(uri)
                    .header("content-encoding", "gzip")
                    .body(Body::from(gz_51m_bytes.clone()))?,
            )
            .await?
            .0,
            StatusCode::PAYLOAD_TOO_LARGE
        );
    }

    // Queue 503
    jobs.set_fail_enqueue(true);
    assert_eq!(
        send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/ir-key-edge")
                .header("x-oneuptime-secret", "slack-signing-secret-1")
                .body(Body::from("{}"))?,
        )
        .await?
        .0,
        StatusCode::SERVICE_UNAVAILABLE
    );
    jobs.set_fail_enqueue(false);

    // Brute force: the 11th different wrong secret is refused 429, and so is
    // every secret after it, before it is compared.
    for i in 0..13 {
        let (st, _, _) = send(
            &app,
            Request::builder()
                .method(Method::POST)
                .uri("/incoming-request/ir-key-edge")
                .header("x-forwarded-for", "198.51.100.88")
                .header("x-oneuptime-secret", format!("bad-s-{i}"))
                .body(Body::from("{}"))?,
        )
        .await?;
        if i >= 10 {
            assert_eq!(st, StatusCode::TOO_MANY_REQUESTS);
        } else {
            assert_eq!(st, StatusCode::UNAUTHORIZED);
        }
    }

    // Sanitize header edge cases (> MAX_PRESENTED_SECRETS=10, empty parts, non-UTF8 header)
    let mut san_hdrs = axum::http::HeaderMap::new();
    san_hdrs.insert(
        "x-oneuptime-secret",
        axum::http::HeaderValue::from_static(", s1, s2, s3, s4, s5, s6, s7, s8, s9, s10, s11, s12"),
    );
    san_hdrs.insert(
        "x-bad-utf8",
        axum::http::HeaderValue::from_bytes(&[0xff, 0xfe])?,
    );
    let san = sanitize_incoming_headers(&san_hdrs);
    assert_eq!(san.presented_secret_hashes.len(), 10);

    // Negative webhook verification handshake branches
    let empty_q = std::collections::HashMap::new();
    let empty_h = axum::http::HeaderMap::new();
    assert!(
        recognize_webhook_verification(&Method::PUT, &empty_h, &empty_q, &json!({}), true)
            .is_none()
    );
    // Event Grid negatives
    let mut aeg_h = axum::http::HeaderMap::new();
    aeg_h.insert(
        "aeg-event-type",
        axum::http::HeaderValue::from_static("Notification"),
    );
    assert!(
        recognize_webhook_verification(&Method::POST, &aeg_h, &empty_q, &json!([]), false)
            .is_none()
    );
    aeg_h.insert(
        "aeg-event-type",
        axum::http::HeaderValue::from_static("SubscriptionValidation"),
    );
    assert!(recognize_webhook_verification(
        &Method::POST,
        &aeg_h,
        &empty_q,
        &json!([{}, {}]),
        false
    )
    .is_none());
    assert!(recognize_webhook_verification(
        &Method::POST,
        &aeg_h,
        &empty_q,
        &json!([{"eventType": "Other", "data": {"validationCode": "abc"}}]),
        false,
    )
    .is_none());
    assert!(recognize_webhook_verification(
        &Method::POST,
        &aeg_h,
        &empty_q,
        &json!([{"eventType": "Microsoft.EventGrid.SubscriptionValidationEvent", "data": {"validationCode": "bad code!"}}]),
        false,
    )
    .is_none());
    // Slack negatives
    assert!(recognize_webhook_verification(
        &Method::POST,
        &empty_h,
        &empty_q,
        &json!({"type": "event_callback"}),
        false
    )
    .is_none());
    assert!(recognize_webhook_verification(
        &Method::POST,
        &empty_h,
        &empty_q,
        &json!({"type": "url_verification", "challenge": "bad space"}),
        false
    )
    .is_none());
    // Graph negative (bad control char token)
    let mut bad_q = std::collections::HashMap::new();
    bad_q.insert("validationToken".to_string(), "bad\ntoken".to_string());
    assert!(
        recognize_webhook_verification(&Method::POST, &empty_h, &bad_q, &json!({}), true).is_none()
    );
    // Okta negative
    let mut okta_h = axum::http::HeaderMap::new();
    okta_h.insert(
        "x-okta-verification-challenge",
        axum::http::HeaderValue::from_static("bad challenge!"),
    );
    assert!(
        recognize_webhook_verification(&Method::GET, &okta_h, &empty_q, &json!({}), true).is_none()
    );
    // CloudEvents negatives (CORS preflight + invalid hostname + overlong hostname)
    let mut ce_h = axum::http::HeaderMap::new();
    ce_h.insert(
        "webhook-request-origin",
        axum::http::HeaderValue::from_static("events.example.com"),
    );
    ce_h.insert(
        "access-control-request-method",
        axum::http::HeaderValue::from_static("POST"),
    );
    assert!(
        recognize_webhook_verification(&Method::OPTIONS, &ce_h, &empty_q, &json!({}), true)
            .is_none()
    );
    ce_h.remove("access-control-request-method");
    ce_h.insert(
        "webhook-request-origin",
        axum::http::HeaderValue::from_static("http://bad/path"),
    );
    assert!(
        recognize_webhook_verification(&Method::OPTIONS, &ce_h, &empty_q, &json!({}), true)
            .is_none()
    );
    let long_host = "a".repeat(300);
    ce_h.insert(
        "webhook-request-origin",
        axum::http::HeaderValue::from_str(&long_host)?,
    );
    assert!(
        recognize_webhook_verification(&Method::OPTIONS, &ce_h, &empty_q, &json!({}), true)
            .is_none()
    );

    Ok(())
}

#[tokio::test]
async fn incoming_bearer_tokens_are_presented_as_node_reads_them() -> TestResult {
    // Node's IncomingRequestSecretRequest.getBearerToken: "Bearer", in any
    // case, then any whitespace; each secret is presented once.
    let mut headers = axum::http::HeaderMap::new();
    headers.insert(
        "authorization",
        axum::http::HeaderValue::from_static("bearer\tTOK"),
    );
    assert_eq!(
        sanitize_incoming_headers(&headers).presented_secret_hashes,
        [sha256_hex(b"TOK")]
    );
    for value in ["Basic abc", "Bearer", "Bearertok"] {
        headers.insert("authorization", axum::http::HeaderValue::from_str(value)?);
        assert!(
            sanitize_incoming_headers(&headers)
                .presented_secret_hashes
                .is_empty(),
            "{value}"
        );
    }
    headers.insert(
        "authorization",
        axum::http::HeaderValue::from_static("Bearer TOK"),
    );
    headers.insert(
        "x-oneuptime-secret",
        axum::http::HeaderValue::from_static("TOK"),
    );
    assert_eq!(
        sanitize_incoming_headers(&headers).presented_secret_hashes,
        [sha256_hex(b"TOK")]
    );

    Ok(())
}

/// Registers an incoming request monitor whose project requires no secret.
fn register_open_monitor(state: &MonitorIngestState, key: &str) {
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: format!("monitor-of-{key}"),
        secret_key: key.to_string(),
        require_secret: false,
        project_secrets: Vec::new(),
    });
}

/// As Node's HTTP reader hands them on: a value's bytes one by one, and the values of a repeated
/// header joined, or the first of a header that it keeps one of.
#[tokio::test]
async fn incoming_request_headers_are_read_as_node_reads_them() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    register_open_monitor(&state, "any-key");
    let app = monitor_ingest::router(state);
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/incoming-request/any-key")
        .header("content-type", "application/json");
    for (name, value) in [
        ("X-Site", &b"K\xf6ln"[..]),
        ("X-Tag", b"one"),
        ("X-Tag", b"two"),
        ("User-Agent", b"first"),
        ("User-Agent", b"second"),
    ] {
        request = request.header(name, value);
    }
    let (status, ..) = send(&app, request.body(Body::from("{}"))?).await?;
    assert_eq!(status, StatusCode::OK);
    let job = jobs.snapshot().pop().ok_or("expected a job")?;
    let received = &job.payload["data"];
    assert_eq!(
        received["requestHeaders"],
        json!({
            "content-type": "application/json",
            "user-agent": "first",
            "x-site": "Köln",
            "x-tag": "one, two",
        })
    );
    for (check_on, value) in [
        ("Request Header", "X-Site"),
        ("Request Header Value", "Köln"),
        ("Request Header Value", "one, two"),
    ] {
        let filter = json!({ "checkOn": check_on, "filterType": "Contains", "value": value });
        let filter = filter.as_object().ok_or("not a filter")?;
        let met = judge_incoming_request_filter(received, filter, Utc::now())?;
        assert!(met.is_some(), "{filter:?}");
    }
    Ok(())
}

/// Whoever opens a heartbeat's address in the browser they use OneUptime in sends their session
/// along, and what a monitor is sent is for its project to read.
#[tokio::test]
async fn a_senders_cookies_are_not_kept_with_their_request() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    register_open_monitor(&state, "any-key");
    let app = monitor_ingest::router(state);
    for (method, uri) in [
        (Method::GET, "/incoming-request/any-key"),
        (Method::HEAD, "/incoming-request/any-key"),
        (
            Method::POST,
            "/incoming-request-ingest/incoming-request/any-key",
        ),
    ] {
        let request = Request::builder()
            .method(&method)
            .uri(uri)
            .header("authorization", "Basic c2VuZGVy")
            .header("cookie", "theme=dark")
            .header("Cookie", "user-token=a-session")
            .body(Body::empty())?;
        assert_eq!(send(&app, request).await?.0, StatusCode::OK, "{method}");
        let job = jobs.snapshot().pop().ok_or("expected a job")?;
        assert_eq!(
            job.payload["data"]["requestHeaders"],
            json!({ "authorization": "Basic c2VuZGVy" }),
            "{method}"
        );
        jobs.clear();
    }
    Ok(())
}

#[tokio::test]
async fn incoming_requests_are_refused_in_nodes_words() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "ir-sec".to_string(),
        secret_key: "sec-key".to_string(),
        require_secret: true,
        project_secrets: vec!["proj-secret".to_string()],
    });
    let app = monitor_ingest::router(state.clone());

    // A request with a key no monitor has is answered as one that is taken,
    // and dropped.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/incoming-request/no-such-key")
        .header("content-type", "text/plain")
        .body(Body::from("not json {"))?;
    let (status, _, answer) = send(&app, req).await?;
    assert_eq!((status, answer.as_slice()), (StatusCode::OK, &b"{}"[..]));
    assert!(jobs.snapshot().is_empty());

    // Refused in Node's words: "not recognized" for a wrong secret or a
    // signature that was checked, "expired" when the only signatures are too
    // old to check, "missing" when nothing, or nothing Node can parse, is.
    let now = chrono::Utc::now().timestamp();
    let old = now - 301;
    let digest = "0".repeat(64);
    let (missing, wrong, expired) = (
        INCOMING_REQUEST_SECRET_MISSING_MESSAGE,
        INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE,
        INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE,
    );
    let refusals: Vec<(Vec<(&str, String)>, &str)> = vec![
        (vec![], missing),
        (vec![("x-oneuptime-secret", "wrong".to_string())], wrong),
        (
            vec![("x-hub-signature-256", format!("SHA256={digest}"))],
            wrong,
        ),
        (
            vec![("x-hub-signature-256", "sha1=abc".to_string())],
            missing,
        ),
        (
            vec![("x-hub-signature-256", "sha256=xyz".to_string())],
            missing,
        ),
        (
            vec![
                ("x-slack-signature", format!("v0={digest}")),
                ("x-slack-request-timestamp", now.to_string()),
            ],
            wrong,
        ),
        (
            vec![
                ("x-slack-signature", format!("v0={digest}")),
                ("x-slack-request-timestamp", old.to_string()),
            ],
            expired,
        ),
        (vec![("x-slack-signature", format!("v0={digest}"))], missing),
        (
            vec![
                ("x-slack-signature", format!("v0={digest}")),
                ("x-slack-request-timestamp", "1e9".to_string()),
            ],
            missing,
        ),
        (
            vec![("stripe-signature", format!("t={now},v0=x,v1={digest}"))],
            wrong,
        ),
        (
            vec![("stripe-signature", format!("t={old},v1={digest}"))],
            expired,
        ),
        (
            vec![("x-oneuptime-signature", format!("t={now},v1={digest}"))],
            wrong,
        ),
        (
            vec![(
                "x-oneuptime-signature",
                format!("t={now},t={now},v1={digest}"),
            )],
            missing,
        ),
        (
            vec![("x-oneuptime-signature", format!("t={now},v1=zz"))],
            missing,
        ),
        (
            vec![("x-oneuptime-signature", format!("t=soon,v1={digest}"))],
            missing,
        ),
        (vec![("x-oneuptime-signature", format!("t={now}"))], missing),
        (
            vec![("x-oneuptime-signature", format!("v1={digest}"))],
            missing,
        ),
        (
            vec![("x-oneuptime-signature", format!("t={now},=x,v1={digest}"))],
            missing,
        ),
        (
            vec![("x-oneuptime-signature", "garbage".to_string())],
            missing,
        ),
        (
            vec![
                ("x-oneuptime-signature", format!("t={old},v1={digest}")),
                ("x-hub-signature-256", format!("sha256={digest}")),
            ],
            wrong,
        ),
    ];
    for (index, (sent, said)) in refusals.into_iter().enumerate() {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/incoming-request/sec-key")
            .header("x-forwarded-for", format!("10.0.0.{index}"))
            .header("content-type", "application/json");
        for (name, value) in &sent {
            req = req.header(*name, value.as_str());
        }
        let (status, _, body) = send(&app, req.body(Body::from("{\"a\":1}"))?).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{sent:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({ "error": said }),
            "{sent:?}"
        );
    }
    assert!(jobs.snapshot().is_empty());
    Ok(())
}

#[tokio::test]
async fn server_monitors_take_their_agent_version_and_a_new_key_as_node_does() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    let record = |key: &str| ServerMonitorRecord {
        monitor_id: "sm-1".to_string(),
        secret_key: key.to_string(),
        watched_processes: WatchedProcesses::default(),
    };
    // Registering a monitor again replaces it: its old key stops working.
    state.register_server_monitor(record("k-old"));
    state.register_server_monitor(record("k-new"));
    let app = monitor_ingest::router(state.clone());
    for (key, expected) in [
        ("k-old", StatusCode::BAD_REQUEST),
        ("k-new", StatusCode::OK),
    ] {
        let req = Request::builder()
            .uri(format!("/server-monitor/secret-key/verify/{key}"))
            .body(Body::empty())?;
        assert_eq!(send(&app, req).await?.0, expected, "{key}");
    }

    // Node's withAgentVersion: the header fills serverMonitorResponse's
    // agentVersion only when that is an object without a version of its own.
    let cases = [
        (json!({"other": 1}), json!({"other": 1})),
        (
            json!({"serverMonitorResponse": {"agentVersion": " 1.0 "}}),
            json!({"serverMonitorResponse": {"agentVersion": " 1.0 "}}),
        ),
        (
            json!({"serverMonitorResponse": {"agentVersion": "  "}}),
            json!({"serverMonitorResponse": {"agentVersion": "2.0"}}),
        ),
        (
            json!({"serverMonitorResponse": {"agentVersion": 5}}),
            json!({"serverMonitorResponse": {"agentVersion": "2.0"}}),
        ),
        (
            json!({"serverMonitorResponse": [1]}),
            json!({"serverMonitorResponse": [1]}),
        ),
    ];
    for (sent, stored) in cases {
        jobs.clear();
        let req = Request::builder()
            .method(Method::POST)
            .uri("/server-monitor/response/ingest/k-new")
            .header("x-oneuptime-agent-version", " 2.0 ")
            .body(Body::from(sent.to_string()))?;
        assert_eq!(send(&app, req).await?.0, StatusCode::OK);
        let job = jobs.snapshot().pop().ok_or("expected a job")?;
        assert_eq!(job.queue, "MonitorIngest");
        assert_eq!(job.payload["jobName"], "server-monitor-ingest");
        assert_eq!(
            job.payload["data"]["serverMonitorResponse"], stored,
            "{sent}"
        );
    }
    Ok(())
}

#[test]
fn probe_key_headers_are_decoded_as_node_decodes_them() -> TestResult {
    // Node's ProbeKeyHeaders.decode: decodeURIComponent, and null when it
    // throws (a `%` without two hex digits after it, or bytes not UTF-8).
    let cases: [(&str, Option<&str>); 9] = [
        ("%41%2Fb", Some("A/b")),
        ("%E2%82%AC", Some("\u{20ac}")),
        ("plain", Some("plain")),
        ("%zz", None),
        ("100%", None),
        ("a%4", None),
        ("a%%41", None),
        ("%FF", None),
        ("%C0%80", None),
    ];
    for (sent, read) in cases {
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "x-oneuptime-probe-key",
            axum::http::HeaderValue::from_str(sent)?,
        );
        assert_eq!(
            read_probe_key_headers(&headers),
            Some((None, read.map(str::to_string))),
            "{sent}"
        );
    }
    Ok(())
}

fn edge_probe(state: &ProbeIngestState) {
    state.register_probe(ProbeRecord {
        id: "p-1".to_string(),
        key: "probe-key-1".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "Probe".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
}

fn probe_post(uri: &str, body: Value) -> Result<Request<Body>, axum::http::Error> {
    let mut body = body;
    body["probeId"] = json!("p-1");
    body["probeKey"] = json!("probe-key-1");
    Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
}

/// What the page of `probe` shows of a refusal, which is noted after the request is answered.
async fn shown_refusal(cache: &Arc<dyn CacheBackend>, probe: &str) -> Option<Value> {
    for _ in 0..300 {
        let shown = read_probe_key_refusal(Some(cache), probe).await;
        if shown.is_some() {
            return shown;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    None
}

#[tokio::test]
async fn a_probes_page_shows_that_its_key_was_refused() -> TestResult {
    let (state, _jobs, _buf) = ProbeIngestState::in_memory();
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let state = state.with_heartbeat_stores(ProbeHeartbeatStores {
        cache: Some(Arc::clone(&cache)),
        ..ProbeHeartbeatStores::default()
    });
    edge_probe(&state);
    state.register_probe(ProbeRecord {
        id: "p-2".to_string(),
        key: "new-key-2".to_string(),
        project_id: Some("proj-1".to_string()),
        name: "Reset".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let reset = json!({
        "previousKeyHash": sha256_hex(b"old-key-2"),
        "resetAt": "2026-03-01T10:00:00Z",
    });
    cache
        .set(
            &probe_key_reset_cache_key("p-2"),
            reset.to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let app = probe_ingest::router(state);

    let with_key = |id: &str, key: &str, version: Value| {
        let body = json!({ "probeId": id, "probeKey": key, "probeVersion": version });
        Request::post("/alive")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
    };
    // A probe that no page shows, one with a key it never had, and one with the key from before
    // its reset, which says no release.
    for (id, key, version) in [
        ("p-9", "a-key", json!("18.8.0")),
        ("P-1", "another-key", json!("v18.8.0")),
        ("p-2", "old-key-2", json!({ "of": "mine" })),
    ] {
        let (status, _, answer) = send(&app, with_key(id, key, version)?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{id}");
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(answer["message"], WRONG_PROBE_ID_OR_KEY_MESSAGE, "{id}");
    }

    let wrong = shown_refusal(&cache, "p-1").await.ok_or("not shown")?;
    assert_eq!(wrong["reason"], "wrongKey");
    assert_eq!(wrong["sentVersion"], "18.8.0");
    assert_eq!(wrong["keyResetAt"], Value::Null);
    let old = shown_refusal(&cache, "p-2").await.ok_or("not shown")?;
    assert_eq!(old["reason"], "keyReset");
    assert_eq!(old["sentVersion"], Value::Null);
    assert_eq!(old["keyResetAt"], "2026-03-01T10:00:00Z");
    assert_eq!(read_probe_key_refusal(Some(&cache), "p-9").await, None);
    Ok(())
}

#[tokio::test]
async fn a_job_says_which_probe_sent_a_report_and_not_its_key() -> TestResult {
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let app = probe_ingest::router(state);
    let failed = json!({
        "packetCaptureId": "7d6c1a52-3d0e-4d5f-9a0b-1f2e3d4c5b6a",
        "status": "Failed",
    });
    for (route, body) in [
        ("response/monitor-test-ingest/t-1", json!({})),
        ("packet-capture/response/ingest", failed),
        ("network-device-diagnostic/response/ingest", json!({})),
        ("openstack/checks/report", json!({})),
        ("data-security/result", json!({})),
        ("data-observability/result", json!({})),
        ("host/test", json!({})),
        ("vmware/collection", json!({ "resourceMetrics": [] })),
    ] {
        jobs.clear();
        let (status, _, _) = send(&app, probe_post(&format!("/probe/{route}"), body)?).await?;
        assert_eq!(status, StatusCode::OK, "{route}");
        let queued: Vec<String> = jobs
            .snapshot()
            .iter()
            .map(|job| job.payload.to_string())
            .collect();
        assert_eq!(queued.len(), 1, "{route}");
        assert!(queued[0].contains("p-1"), "{route}: {}", queued[0]);
        assert!(!queued[0].contains("probe-key-1"), "{route}: {}", queued[0]);
    }
    Ok(())
}

#[tokio::test]
async fn probe_syslog_batches_are_refused_and_skipped_as_node_does() -> TestResult {
    let (state, _jobs, buf) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let app = probe_ingest::router(state);

    // Node: no messages, or an empty list of them, is an unreadable report.
    for body in [
        json!({}),
        json!({"syslogMessages": []}),
        json!({"syslogMessages": "x"}),
    ] {
        let (status, _, answer) = send(&app, probe_post("/probe/syslog", body.clone())?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            serde_json::from_slice::<Value>(&answer)?["message"],
            UNREADABLE_SYSLOG_BATCH_MESSAGE
        );
    }

    // An ingest that cannot file a probe's syslog under its devices' services - it has no
    // database and no telemetry ingest - refuses it as not stored, as Node answers a batch it
    // could not store: the probe sends it again (`probe_syslog_filed_and_read` stores it).
    let body = json!({"syslogMessages": ["<14>Jan  1 00:00:00 h1 app: lost"]});
    let (status, headers, answer) = send(&app, probe_post("/probe/syslog", body)?).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&answer)?["message"],
        PROBE_SYSLOG_STORAGE_UNAVAILABLE_MESSAGE
    );
    assert!(buf.rows_for_table("LogItemV3").is_empty());
    Ok(())
}

#[tokio::test]
async fn probe_flow_batches_are_refused_in_nodes_words() -> TestResult {
    let (state, _jobs, buf) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let app = probe_ingest::router(state);

    // Node: no records, or an empty list of them, is an unreadable report.
    for body in [
        json!({}),
        json!({"flowRecords": []}),
        json!({"flowRecords": "x"}),
    ] {
        let (status, _, answer) =
            send(&app, probe_post("/probe/network-flow", body.clone())?).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
        assert_eq!(
            serde_json::from_slice::<Value>(&answer)?["message"],
            UNREADABLE_NETWORK_FLOW_BATCH_MESSAGE
        );
    }
    // So is a batch of more records than one request carries.
    let too_many = vec![json!({"srcIp": "10.0.0.1"}); MAX_NETWORK_FLOW_RECORDS + 1];
    let body = json!({ "flowRecords": too_many });
    let (status, _, answer) = send(&app, probe_post("/probe/network-flow", body)?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        serde_json::from_slice::<Value>(&answer)?["message"],
        "This probe sent network flow records this OneUptime server cannot read (more than 10000 \
         flow records in one request). Update the probe to the release this OneUptime server \
         runs, then restart it."
    );
    assert!(buf.rows_for_table("NetworkFlowV1").is_empty());
    Ok(())
}

/// What the last Node server made of emails posted to it: its answer and the jobs it queued.
const NODE_EMAILS: &str = include_str!("../fixtures/node_inbound_emails.json");

#[tokio::test]
async fn inbound_emails_are_read_as_node_reads_them() -> TestResult {
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    state.set_inbound_email(
        Some(" In.Example.COM ".to_string()),
        Some("email-secret".to_string()),
    );
    let app = probe_ingest::router(state);
    let post = |content_type: &str, body: String| {
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-email/sendgrid/email-secret")
            .header("content-type", content_type)
            .body(Body::from(body))
    };
    // The data of each job that waits, and the moments they say the email came at.
    let queued = || {
        let mut moments = Vec::new();
        let mut emails = Vec::new();
        for job in jobs.snapshot() {
            assert_eq!(job.queue, "MonitorIngest");
            assert_eq!(job.payload["jobName"], "incoming-email-ingest");
            let mut email = job.payload["data"].clone();
            moments.extend(
                email
                    .as_object_mut()
                    .and_then(|email| email.remove("receivedAt")),
            );
            emails.push(email);
        }
        jobs.clear();
        (emails, moments)
    };

    let node: Vec<Value> = serde_json::from_str(NODE_EMAILS)?;
    for email in &node {
        let name = &email["name"];
        let of = |field: &str| email[field].as_str().unwrap_or_default();
        let (status, _, answer) = send(&app, post(of("type"), of("body").to_string())?).await?;
        assert_eq!(status.as_u16(), email["status"], "{name}");
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(answer["message"], email["message"], "{name}");
        let (ours, moments) = queued();
        let node_queued: Vec<&Value> = email["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|job| &job["data"])
            .collect();
        assert_eq!(ours.iter().collect::<Vec<_>>(), node_queued, "{name}");
        // A page an email leads to is timed from when it came, the same for all it was sent to.
        assert_eq!(moments.len(), ours.len(), "{name}");
        assert!(moments.windows(2).all(|two| two[0] == two[1]), "{name}");
    }

    // The same fields are taken as JSON too, which Node does not read.
    let email = json!({
        "to": ["Ops <OPS@in.example.com>", "x"], "from": "A <A@Shop.Example>", "subject": 42, "html": null,
        "headers": "A: b", "envelope": { "to": ["ops@in.example.com", 5, null] },
        "attachments": 1, "attachment-info": r#"{"attachment1":{"filename":"a.txt","content-length":3}}"#,
    });
    let (status, _, _) = send(&app, post("application/json", email.to_string())?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        queued().0,
        [json!({
            "customLocalPart": "ops",
            "emailFrom": "a@shop.example",
            "emailTo": "ops@in.example.com",
            "emailToAddresses": ["ops@in.example.com"],
            "emailCcAddresses": [],
            "emailSubject": "42",
            "emailBody": "",
            "emailHeaders": { "A": "b" },
            "attachments": [{ "filename": "a.txt", "contentType": "application/octet-stream", "size": 3 }],
        })]
    );
    let nobody = json!({ "to": "ops@other.example" }).to_string();
    let (status, _, answer) = send(&app, post("application/json", nobody)?).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let answer: Value = serde_json::from_slice(&answer)?;
    assert_eq!(answer["message"], INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE);

    // SendGrid says no size of an attachment: it is that of what was uploaded, which is not kept.
    let with_files = |files: usize| {
        let files: String = (1..=files)
            .map(|n| format!("--sg\r\nContent-Disposition: form-data; name=\"attachment{n}\"; filename=\"{n}.log\"\r\n\r\nsecret\r\n"))
            .collect();
        format!(
            "--sg\r\nContent-Disposition: form-data; name=\"to\"\r\n\r\nops@in.example.com\r\n\
             --sg\r\nContent-Disposition: form-data; name=\"attachments\"\r\n\r\n1\r\n\
             --sg\r\nContent-Disposition: form-data; name=\"attachment-info\"\r\n\r\n\
             {{\"attachment1\":{{\"filename\":\"1.log\",\"type\":\"text/plain\"}}}}\r\n{files}--sg--\r\n"
        )
    };
    let form = "multipart/form-data; boundary=sg";
    let (status, _, _) = send(&app, post(form, with_files(1))?).await?;
    assert_eq!(status, StatusCode::OK);
    let (emails, _) = queued();
    assert_eq!(
        emails[0]["attachments"],
        json!([{ "filename": "1.log", "contentType": "text/plain", "size": 6 }])
    );
    assert!(!emails[0].to_string().contains("secret"));
    let (status, _, answer) = send(&app, post(form, with_files(51))?).await?;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        serde_json::from_slice::<Value>(&answer)?,
        json!({ "error": "The email has more than 50 attachments." })
    );
    assert!(queued().0.is_empty());
    Ok(())
}

/// Each address that an email went to gets a job with the whole email, and one delivery takes no
/// more of the queue than this.
#[tokio::test]
async fn an_email_is_queued_for_a_hundred_addresses_and_in_a_hundred_megabytes_at_most(
) -> TestResult {
    const MEGABYTE: usize = 1024 * 1024;
    let (logged, _guard) = crate::logged::Logged::start();
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    state.set_inbound_email(
        Some("in.example.com".to_string()),
        Some("email-secret".to_string()),
    );
    let app = probe_ingest::router(state);
    for (addresses, length, queued) in [
        (3, 1, 3),
        (1_000, 1, 100),
        (10, 20 * MEGABYTE, 4),
        (2, 45 * MEGABYTE, 2),
    ] {
        let to = (1..=addresses).map(|n| format!("ops-{n}@in.example.com"));
        let email = json!({
            "envelope": { "to": to.collect::<Vec<_>>() },
            "text": "a".repeat(length),
        });
        let request = Request::post("/incoming-email/sendgrid/email-secret")
            .header("content-type", "application/json")
            .body(Body::from(email.to_string()))?;
        let (status, _, _) = send(&app, request).await?;
        assert_eq!(status, StatusCode::OK);
        let waiting = jobs.snapshot().into_iter();
        let names: Vec<Value> = waiting
            .map(|job| job.payload["data"]["customLocalPart"].clone())
            .collect();
        jobs.clear();
        let first: Vec<String> = (1..=queued).map(|n| format!("ops-{n}")).collect();
        assert_eq!(names, first, "{addresses} addresses, {length} characters");
        let left_out = format!("the first {queued} of the {addresses} addresses");
        let said = logged.with(&left_out).len();
        assert_eq!(said, usize::from(queued < addresses), "{left_out}");
    }
    Ok(())
}

/// SendGrid hands an email's text on in the character set that it was written in, and says which
/// that is.
#[tokio::test]
async fn an_email_is_read_in_the_character_set_that_it_was_written_in() -> TestResult {
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    state.set_inbound_email(
        Some("in.example.com".to_string()),
        Some("email-secret".to_string()),
    );
    let app = probe_ingest::router(state);
    let charsets = json!({
        "to": "UTF-8", "subject": "UTF-8", "text": "iso-8859-1", "html": "us-ascii", "from": "gbk"
    });
    let charsets = charsets.to_string();
    let fields: [(&str, &[u8]); 6] = [
        ("text", b"St\xF6rung: 3 \x80 zu wenig"),
        ("to", b"ops@in.example.com"),
        ("from", b"\xBC\xE0\xBF\xD8 <monitoring@shop.example>"),
        ("subject", "Störung".as_bytes()),
        ("html", "<p>Störung</p>".as_bytes()),
        ("charsets", charsets.as_bytes()),
    ];
    let mut form: Vec<u8> = Vec::new();
    for (name, value) in fields {
        let head = format!("--sg\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n");
        form.extend_from_slice(head.as_bytes());
        form.extend_from_slice(value);
        form.extend_from_slice(b"\r\n");
    }
    form.extend_from_slice(b"--sg--\r\n");
    let request = Request::builder()
        .method(Method::POST)
        .uri("/incoming-email/sendgrid/email-secret")
        .header("content-type", "multipart/form-data; boundary=sg")
        .body(Body::from(form))?;
    let (status, _, _) = send(&app, request).await?;
    assert_eq!(status, StatusCode::OK);
    let queued = jobs.snapshot();
    let email = &queued[0].payload["data"];
    assert_eq!(email["emailBody"], "Störung: 3 € zu wenig");
    assert_eq!(email["emailSubject"], "Störung");
    // What is UTF-8 is read as such, whatever its label says.
    assert_eq!(email["emailBodyHtml"], "<p>Störung</p>");
    assert_eq!(email["emailFrom"], "monitoring@shop.example");
    Ok(())
}

/// The traps a probe sends wait in the list of the device they came from, in the order they came
/// (#17350): all of a batch, or none of it while the queue is away. A device that sends more than
/// can wait loses its oldest, and the log says so.
#[tokio::test]
async fn the_traps_a_probe_sends_wait_in_the_list_of_their_sender() -> TestResult {
    let (logged, _guard) = crate::logged::Logged::start();
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let app = probe_ingest::router(state);
    let trap = |address: &str, id: usize| json!({ "sourceIpAddress": address, "id": id });
    let waiting = || -> Vec<(String, Vec<u64>)> {
        let lists = jobs.lists_of("probe-snmp-trap-list").into_iter();
        let ids = lists.map(|list| {
            let traps = list.items.iter();
            let ids = traps.filter_map(|item| item["snmpTrap"]["id"].as_u64());
            (list.list, ids.collect())
        });
        ids.collect()
    };
    let batch = json!({ "snmpTraps": [
        trap("192.0.2.1", 1), trap("192.0.2.2", 2), trap("192.0.2.1", 3),
    ]});
    jobs.set_fail_enqueue(true);
    let (status, headers, _) =
        send(&app, probe_post("/probe/snmp-trap/batch", batch.clone())?).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(headers.contains_key("retry-after"));
    assert_eq!(waiting(), []);
    jobs.set_fail_enqueue(false);

    let single = json!({ "snmpTrap": trap("192.0.2.1", 4) });
    let taken = json!({ "result": "processing", "accepted": 3 });
    for (uri, body, expected) in [
        ("/probe/snmp-trap/batch", batch, taken),
        ("/probe/snmp-trap", single, json!({})),
    ] {
        let (status, _, answer) = send(&app, probe_post(uri, body)?).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&answer)?, expected);
    }
    assert_eq!(
        waiting(),
        [
            ("p-1/192.0.2.1".to_string(), vec![1, 3, 4]),
            ("p-1/192.0.2.2".to_string(), vec![2]),
        ]
    );
    // One job for each list, however many traps wait in it.
    let queued: Vec<Value> = jobs.snapshot().into_iter().map(|job| job.payload).collect();
    assert_eq!(
        queued,
        [
            json!({ "list": "p-1/192.0.2.1" }),
            json!({ "list": "p-1/192.0.2.2" }),
        ]
    );

    for batch in 0..51 {
        let traps: Vec<Value> = (0..200)
            .map(|at| trap("192.0.2.3", batch * 200 + at))
            .collect();
        let sent = probe_post("/probe/snmp-trap/batch", json!({ "snmpTraps": traps }))?;
        assert_eq!(send(&app, sent).await?.0, StatusCode::OK);
    }
    assert_eq!(waiting()[2].1, (200..10_200).collect::<Vec<u64>>());
    let dropped = logged.with(
        "SNMP traps from 192.0.2.3 via probe p-1: more than 10000 are waiting to be processed, \
         so the oldest 200 were dropped.",
    );
    assert_eq!(dropped.len(), 1, "{:?}", logged.with("dropped"));
    Ok(())
}

/// A queue that is down: it can neither take a job nor tell its backlog.
#[derive(Debug)]
struct DownQueue;

#[async_trait::async_trait]
impl ou_ingest::auth::JobEnqueuer for DownQueue {
    async fn enqueue(
        &self,
        _job: &ou_jobs::EnqueueJob,
    ) -> Result<Option<i64>, ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
    async fn enqueue_many(
        &self,
        _jobs: &[ou_jobs::EnqueueJob],
    ) -> Result<(), ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
    async fn push_to_lists(
        &self,
        _queue: &str,
        _lists: &[ou_jobs::ListItems],
        _most: u32,
    ) -> Result<Vec<(String, u64)>, ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
    async fn backlog_size(&self) -> Result<u64, ou_ingest::auth::JobEnqueueError> {
        Err(ou_ingest::auth::JobEnqueueError::Unavailable(
            "down".to_string(),
        ))
    }
}

#[tokio::test]
async fn probe_queue_size_is_the_queue_backlog_and_503_when_it_cannot_be_read() -> TestResult {
    // The stand-in for Node's count of the probe's overdue monitors.
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let job = ou_jobs::EnqueueJob::new("MonitorIngest", json!({}));
    ou_ingest::auth::JobEnqueuer::enqueue(jobs.as_ref(), &job).await?;
    let app = probe_ingest::router(state);
    let (status, _, answer) = send(&app, probe_post("/metrics/queue-size", json!({}))?).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        serde_json::from_slice::<Value>(&answer)?,
        json!({"queueSize": 1})
    );

    let state = ProbeIngestState::new(
        Arc::new(DownQueue),
        Arc::new(ou_ingest::auth::MemoryIngestBuffer::new()),
    );
    edge_probe(&state);
    let app = probe_ingest::router(state);
    let (status, headers, _) = send(&app, probe_post("/metrics/queue-size", json!({}))?).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    Ok(())
}

#[tokio::test]
async fn incoming_request_bodies_are_read_as_node_reads_them() -> TestResult {
    let (state, jobs) = MonitorIngestState::in_memory();
    register_open_monitor(&state, "any-key");
    let app = monitor_ingest::router(state);
    // (Content-Type, body, what the monitor gets): StartServer's JSON and
    // form parsers, WebhookRequestBody for text/plain and +json, else {}.
    let form = "application/x-www-form-urlencoded";
    let cases: [(Option<&str>, &[u8], Value); 14] = [
        (
            Some("application/json; charset=utf-8"),
            br#"{"a":1}"#,
            json!({"a": 1}),
        ),
        (Some(form), b"a=1&b=x+y", json!({"a": "1", "b": "x y"})),
        (
            Some(form),
            b"alert[name]=CPU&alert[host]=web-1&tags[]=a&tags[]=b&items[0][id]=7",
            json!({
                "alert": {"name": "CPU", "host": "web-1"},
                "tags": ["a", "b"],
                "items": [{"id": "7"}],
            }),
        ),
        (
            Some(form),
            b"x=1&x=2&__proto__[admin]=1",
            json!({"x": ["1", "2"]}),
        ),
        (Some("text/plain"), b"{ nope", json!("{ nope")),
        (Some("text/plain"), b"  \n", json!({})),
        (Some("text/plain"), "\u{feff}[1]".as_bytes(), json!([1])),
        (Some("text/plain"), b"5", json!("5")),
        (
            Some("text/plain; charset=iso-8859-1"),
            b"caf\xe9",
            json!("caf\u{e9}"),
        ),
        (
            Some("application/cloudevents+json"),
            br#"{"id":"e"}"#,
            json!({"id": "e"}),
        ),
        (
            Some("application/cloudevents+json"),
            b"not json",
            json!("not json"),
        ),
        (Some("application/xml"), b"<a/>", json!({})),
        (None, b"hello", json!({})),
        (Some("application/json"), b"", json!({})),
    ];
    let request = |content_type: Option<&str>, body: Vec<u8>| {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/incoming-request/any-key");
        if let Some(content_type) = content_type {
            req = req.header("content-type", content_type);
        }
        req.body(Body::from(body))
    };
    for (content_type, body, read) in cases {
        jobs.clear();
        let sent = String::from_utf8_lossy(body).into_owned();
        let (status, _, _) = send(&app, request(content_type, body.to_vec())?).await?;
        assert_eq!(status, StatusCode::OK, "{content_type:?} {sent}");
        let job = jobs.snapshot().pop().ok_or("expected a job")?;
        let queued = IncomingRequestJobData::read(&job.payload["data"])?;
        assert_eq!(
            queued.request_body.map(Value::from),
            Some(read),
            "{content_type:?} {sent}"
        );
    }
    // What those parsers refuse is refused in the same words, and not queued.
    let json = "application/json";
    let latin_form = "application/x-www-form-urlencoded; charset=iso-8859-1";
    for (content_type, body, refusal) in [
        (json, "not json".to_string(), BodyRefusal::NotJson),
        (json, "5".to_string(), BodyRefusal::NotJson),
        (form, "a=1&".repeat(1000), BodyRefusal::TooManyFields),
        (
            form,
            format!("a{}=1", "[b]".repeat(33)),
            BodyRefusal::TooDeep,
        ),
        (latin_form, "a=1".to_string(), BodyRefusal::CharacterSet),
    ] {
        jobs.clear();
        let req = request(Some(content_type), body.into_bytes())?;
        let (status, _, answer) = send(&app, req).await?;
        assert_eq!(status, refusal.status(), "{refusal:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&answer)?,
            json!({ "error": refusal.to_string() })
        );
        assert!(jobs.snapshot().is_empty());
    }
    Ok(())
}

#[test]
fn a_verification_answer_drops_headers_it_cannot_send() {
    let answer = VerificationAnswer {
        provider: VerificationProvider::CloudEvents,
        json_body: None,
        text_body: None,
        extra_headers: vec![
            ("bad name".to_string(), "x".to_string()),
            ("x-good".to_string(), "line\nbreak".to_string()),
            ("Allow".to_string(), "GET".to_string()),
        ],
    };
    let resp = answer.into_response();
    assert_eq!(
        resp.headers().get("allow").and_then(|v| v.to_str().ok()),
        Some("GET")
    );
    assert!(resp.headers().get("x-good").is_none());
    assert_eq!(resp.headers().len(), 3);
}

/// Sends `body` to `uri` as from `forwarded`, the X-Forwarded-For a client
/// wrote ahead of the one entry the trusted proxy appended.
async fn send_forwarded(
    app: &axum::Router,
    uri: &str,
    forwarded: &str,
    extra: &[(&str, &str)],
    body: String,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("x-forwarded-for", forwarded)
        .header("content-type", "application/json");
    for (name, value) in extra {
        req = req.header(*name, *value);
    }
    let (status, _, _) = send(app, req.body(Body::from(body))?).await?;
    Ok(status)
}

#[tokio::test]
async fn wrong_keys_are_counted_for_the_address_the_proxy_saw_not_one_the_client_wrote(
) -> TestResult {
    let (state, _jobs, _buf) = ProbeIngestState::in_memory();
    state.register_probe(ProbeRecord {
        id: "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d".to_string(),
        key: concat!("probe", "-key-", "right").to_string(),
        project_id: None,
        name: "p".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    state.set_register_probe_key(Some(concat!("register", "-key-", "right").to_string()));
    let probes = probe_ingest::router(state);

    let (monitors_state, _jobs) = MonitorIngestState::in_memory();
    monitors_state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "8d0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c6".to_string(),
        secret_key: "xff-key".to_string(),
        require_secret: true,
        project_secrets: vec![concat!("monitor", "-secret-", "right").to_string()],
    });
    let monitors = monitor_ingest::router(monitors_state);

    // Each guess names a new client of its own before the proxy's entry: ten different wrong
    // keys are answered as wrong keys, the eleventh is refused.
    let mut statuses = Vec::new();
    for guess in 0..11 {
        let forwarded = format!("192.0.2.{guess}, 198.51.100.40");
        statuses.push(
            send_forwarded(
                &probes,
                "/alive",
                &forwarded,
                &[],
                format!(r#"{{"probeId":"0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d","probeKey":"guess-{guess}"}}"#),
            )
            .await?,
        );
    }
    assert_eq!(
        statuses.last(),
        Some(&StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );

    let mut statuses = Vec::new();
    for guess in 0..11 {
        let forwarded = format!("192.0.2.{guess}, 198.51.100.41");
        statuses.push(
            send_forwarded(
                &probes,
                "/register",
                &forwarded,
                &[],
                format!(r#"{{"registerProbeKey":"guess-{guess}","probeKey":"k","probeName":"n"}}"#),
            )
            .await?,
        );
    }
    assert_eq!(
        statuses.last(),
        Some(&StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );

    // A monitor's limit is Node's: 10 different wrong secrets.
    let mut statuses = Vec::new();
    for guess in 0..11 {
        let forwarded = format!("192.0.2.{guess}, 198.51.100.42");
        let secret = format!("wrong-secret-{guess}");
        statuses.push(
            send_forwarded(
                &monitors,
                "/incoming-request/xff-key",
                &forwarded,
                &[("x-oneuptime-secret", secret.as_str())],
                "{}".to_string(),
            )
            .await?,
        );
    }
    assert_eq!(
        statuses.last(),
        Some(&StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );

    // A private network address is never counted: the bundled probes share one.
    for guess in 0..8 {
        let status = send_forwarded(
            &probes,
            "/alive",
            "10.1.2.3",
            &[],
            format!(r#"{{"probeId":"0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d","probeKey":"private-{guess}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    Ok(())
}

/// Sends `body` to `uri` over a connection from `peer`, with no proxy in
/// front: what `into_make_service_with_connect_info` hands each request.
async fn send_from_peer(
    app: &axum::Router,
    uri: &str,
    peer: &str,
    extra: &[(&str, &str)],
    body: String,
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let peer: SocketAddr = SocketAddr::new(peer.parse()?, 40_000);
    let mut req = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .extension(ConnectInfo(peer));
    for (name, value) in extra {
        req = req.header(*name, *value);
    }
    let (status, _, _) = send(app, req.body(Body::from(body))?).await?;
    Ok(status)
}

#[tokio::test]
async fn without_a_proxy_wrong_keys_are_counted_for_the_socket_so_one_client_locks_out_no_other(
) -> TestResult {
    let right_probe_key = concat!("probe", "-key-", "right");
    let right_register_key = concat!("register", "-key-", "right");
    let right_secret = concat!("monitor", "-secret-", "right");
    let (state, _jobs, _buf) = ProbeIngestState::in_memory();
    state.register_probe(ProbeRecord {
        id: "1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e".to_string(),
        key: right_probe_key.to_string(),
        project_id: None,
        name: "p".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    state.set_register_probe_key(Some(right_register_key.to_string()));
    let probes = probe_ingest::router(state);

    let (monitors_state, _jobs) = MonitorIngestState::in_memory();
    monitors_state.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "9e0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3c7".to_string(),
        secret_key: "peer-key".to_string(),
        require_secret: true,
        project_secrets: vec![right_secret.to_string()],
    });
    let monitors = monitor_ingest::router(monitors_state);

    // One client guesses from its own address, IPv4 and IPv6 alike; another,
    // holding the right key, calls from a different one.
    for (guesser, other) in [
        ("203.0.113.5", "198.51.100.9"),
        ("2001:db8::5", "2001:db9::9"),
    ] {
        let mut statuses = Vec::new();
        for guess in 0..11 {
            statuses.push(
                send_from_peer(
                    &probes,
                    "/alive",
                    guesser,
                    &[],
                    format!(r#"{{"probeId":"1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e","probeKey":"guess-{guess}"}}"#),
                )
                .await?,
            );
        }
        assert_eq!(
            statuses.last(),
            Some(&StatusCode::TOO_MANY_REQUESTS),
            "{statuses:?}"
        );
        let right_probe = format!(
            r#"{{"probeId":"1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e","probeKey":"{right_probe_key}"}}"#
        );
        assert_eq!(
            send_from_peer(&probes, "/alive", other, &[], right_probe.clone()).await?,
            StatusCode::OK
        );
        // The guesser is refused whichever key it carries, the right one too.
        assert_eq!(
            send_from_peer(&probes, "/alive", guesser, &[], right_probe).await?,
            StatusCode::TOO_MANY_REQUESTS
        );

        let mut statuses = Vec::new();
        for guess in 0..11 {
            statuses.push(
                send_from_peer(
                    &probes,
                    "/register",
                    guesser,
                    &[],
                    format!(
                        r#"{{"registerProbeKey":"guess-{guess}","probeKey":"k","probeName":"n"}}"#
                    ),
                )
                .await?,
            );
        }
        assert_eq!(
            statuses.last(),
            Some(&StatusCode::TOO_MANY_REQUESTS),
            "{statuses:?}"
        );
        let registration = format!(
            r#"{{"registerProbeKey":"{right_register_key}","probeKey":"k-{other}","probeName":"n"}}"#
        );
        assert_eq!(
            send_from_peer(&probes, "/register", other, &[], registration).await?,
            StatusCode::OK
        );

        let mut statuses = Vec::new();
        for guess in 0..11 {
            let secret = format!("wrong-secret-{guess}");
            statuses.push(
                send_from_peer(
                    &monitors,
                    "/incoming-request/peer-key",
                    guesser,
                    &[("x-oneuptime-secret", secret.as_str())],
                    "{}".to_string(),
                )
                .await?,
            );
        }
        assert_eq!(
            statuses.last(),
            Some(&StatusCode::TOO_MANY_REQUESTS),
            "{statuses:?}"
        );
        assert_eq!(
            send_from_peer(
                &monitors,
                "/incoming-request/peer-key",
                other,
                &[("x-oneuptime-secret", right_secret)],
                "{}".to_string(),
            )
            .await?,
            StatusCode::OK
        );
        // Checked before its secret is compared: the right one is refused too.
        assert_eq!(
            send_from_peer(
                &monitors,
                "/incoming-request/peer-key",
                guesser,
                &[("x-oneuptime-secret", right_secret)],
                "{}".to_string(),
            )
            .await?,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    // A socket on a private network is never counted: the bundled probes share one.
    for guess in 0..8 {
        let status = send_from_peer(
            &probes,
            "/alive",
            "10.0.0.7",
            &[],
            format!(r#"{{"probeId":"1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e","probeKey":"private-{guess}"}}"#),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    Ok(())
}

#[tokio::test]
async fn with_no_trusted_proxy_the_socket_is_the_client_whatever_the_header_says() -> TestResult {
    let (mut state, _jobs, _buf) = ProbeIngestState::in_memory();
    state.client_ip = ClientIpResolver::new(0);
    let right_key = concat!("probe", "-key-", "right");
    state.register_probe(ProbeRecord {
        id: "2c3d4e5f-6a7b-4c8d-8e9f-1a2b3c4d5e6f".to_string(),
        key: right_key.to_string(),
        project_id: None,
        name: "p".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let probes = probe_ingest::router(state);

    // TRUSTED_PROXY_HOPS=0: X-Forwarded-For is the caller's own writing, so
    // a new address in it each time buys no new client.
    let mut statuses = Vec::new();
    for guess in 0..11 {
        let forwarded = format!("192.0.2.{guess}");
        statuses.push(
            send_from_peer(
                &probes,
                "/alive",
                "203.0.113.77",
                &[("x-forwarded-for", forwarded.as_str())],
                format!(r#"{{"probeId":"2c3d4e5f-6a7b-4c8d-8e9f-1a2b3c4d5e6f","probeKey":"guess-{guess}"}}"#),
            )
            .await?,
        );
    }
    assert_eq!(
        statuses.last(),
        Some(&StatusCode::TOO_MANY_REQUESTS),
        "{statuses:?}"
    );
    let right =
        format!(r#"{{"probeId":"2c3d4e5f-6a7b-4c8d-8e9f-1a2b3c4d5e6f","probeKey":"{right_key}"}}"#);
    assert_eq!(
        send_from_peer(&probes, "/alive", "203.0.113.78", &[], right).await?,
        StatusCode::OK
    );
    Ok(())
}

#[test]
fn probe_and_monitor_records_print_no_secret() {
    let probe = ProbeRecord {
        id: "probe-1".to_string(),
        key: concat!("probe", "-secret-", "value").to_string(),
        project_id: None,
        name: "p".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    };
    let server = ServerMonitorRecord {
        monitor_id: "sm-1".to_string(),
        secret_key: concat!("server", "-secret-", "value").to_string(),
        watched_processes: WatchedProcesses::default(),
    };
    let incoming = IncomingRequestMonitorPolicy {
        monitor_id: "ir-1".to_string(),
        secret_key: concat!("incoming", "-secret-", "value").to_string(),
        require_secret: true,
        project_secrets: vec![concat!("project", "-secret-", "value").to_string()],
    };
    for printed in [
        format!("{probe:?}"),
        format!("{server:?}"),
        format!("{incoming:?}"),
    ] {
        assert!(!printed.contains("-secret-"), "{printed}");
        assert!(printed.contains("[redacted]"), "{printed}");
    }
}

/// What `app` answers, over a real connection, a request whose body comes in chunks with no
/// length - `sent` of it, and never the chunk that ends it: an answer that comes was given with
/// the rest of the body unread. `None` when none came, the server still waiting for more of it.
async fn answer_with_the_rest_unsent(
    app: axum::Router,
    head: &str,
    sent: &[u8],
) -> Result<Option<(u16, Value)>, Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    let (mut reading, mut writing) = tokio::net::TcpStream::connect(address).await?.into_split();
    let mut request = head.as_bytes().to_vec();
    for chunk in sent.chunks(16 * 1024) {
        request.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        request.extend_from_slice(chunk);
        request.extend_from_slice(b"\r\n");
    }
    // Written beside the read, and held open after: the body never ends.
    let writer = tokio::spawn(async move {
        let _ = tokio::io::AsyncWriteExt::write_all(&mut writing, &request).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(writing);
    });
    let mut answer: Vec<u8> = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), async {
        let mut buffer = [0u8; 8192];
        while complete_answer_length(&answer).is_none_or(|length| answer.len() < length) {
            match tokio::io::AsyncReadExt::read(&mut reading, &mut buffer).await {
                Ok(0) | Err(_) => break,
                Ok(read) => answer.extend_from_slice(&buffer[..read]),
            }
        }
    })
    .await;
    writer.abort();
    server.abort();
    let text = String::from_utf8_lossy(&answer).into_owned();
    let Some(status) = text
        .strip_prefix("HTTP/1.1 ")
        .and_then(|rest| rest.get(..3))
        .and_then(|code| code.parse::<u16>().ok())
    else {
        return Ok(None);
    };
    let body = text
        .split_once("\r\n\r\n")
        .and_then(|(_, body)| serde_json::from_str(body).ok())
        .unwrap_or(Value::Null);
    Ok(Some((status, body)))
}

/// How long an answer is - its head and the body its Content-Length gives - once its head is in.
fn complete_answer_length(answer: &[u8]) -> Option<usize> {
    let head_end = answer.windows(4).position(|four| four == b"\r\n\r\n")? + 4;
    let head = String::from_utf8_lossy(&answer[..head_end]).to_ascii_lowercase();
    let length = head
        .lines()
        .find_map(|line| line.strip_prefix("content-length:"))
        .and_then(|value| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    Some(head_end + length)
}

/// A probe's collection is read only once its probe is known (Node's
/// `PROBE_COLLECTION_MIDDLEWARES`, #10222, #10260): a wrong key in its headers is refused before
/// a byte of its body is sent, and an older probe's report - which names its probe only at its
/// start - once its opening names a wrong key or no probe at all, compressed or not, while the
/// rest of it is still unsent. The right key, in its headers or its opening, has the whole
/// collection read and queued.
#[tokio::test]
async fn a_collection_is_read_only_once_its_probe_is_known() -> TestResult {
    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    state.register_probe(ProbeRecord {
        id: "p-collects".to_string(),
        key: "collecting-probe-key".to_string(),
        project_id: Some("proj-collects".to_string()),
        name: "Collects".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let app = probe_ingest::router(state);
    let head = |path: &str, extra: &str| {
        format!(
            "POST {path} HTTP/1.1\r\nHost: oneuptime.test\r\nTransfer-Encoding: chunked\r\n{extra}\r\n"
        )
    };

    // A wrong key in its headers: refused with none of the body sent.
    let (status, answer) = answer_with_the_rest_unsent(
        app.clone(),
        &head(
            "/probe/vmware/collection",
            "x-oneuptime-probe-id: p-collects\r\nx-oneuptime-probe-key: wrong-key\r\n",
        ),
        b"",
    )
    .await?
    .ok_or("a wrong key in the headers waited for the body")?;
    assert_eq!(status, 400);
    assert_eq!(answer["message"], WRONG_PROBE_ID_OR_KEY_MESSAGE);

    // An older probe's report naming a wrong key at its start: 16 KiB of it sent, then nothing.
    let mut wrong_opening = br#"{"probeId":"p-collects","probeKey":"wrong-key","vms":["#.to_vec();
    wrong_opening.resize(16 * 1024, b' ');
    let (status, answer) = answer_with_the_rest_unsent(
        app.clone(),
        &head("/probe/openstack/collection", ""),
        &wrong_opening,
    )
    .await?
    .ok_or("a wrong key in the opening waited for the rest of the report")?;
    assert_eq!(status, 400);
    assert_eq!(answer["message"], WRONG_PROBE_ID_OR_KEY_MESSAGE);

    // The same, gzip-compressed: the opening is inflated no further than it takes.
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(br#"{"probeId":"p-collects","probeKey":"wrong-key","vms":["#)?;
    for index in 0..200_000 {
        gz.write_all(format!("{{\"vm\":{index}}},").as_bytes())?;
    }
    let compressed = gz.finish()?;
    let (status, answer) = answer_with_the_rest_unsent(
        app.clone(),
        &head("/probe/xcp-ng/collection", "Content-Encoding: gzip\r\n"),
        &compressed[..16 * 1024],
    )
    .await?
    .ok_or("a compressed report's opening waited for the rest of it")?;
    assert_eq!(status, 400);
    assert_eq!(answer["message"], WRONG_PROBE_ID_OR_KEY_MESSAGE);

    // A report that opens with anything else is refused as one that names no probe.
    let mut nameless = br#"{"vms":["#.to_vec();
    nameless.resize(16 * 1024, b' ');
    let (status, answer) = answer_with_the_rest_unsent(
        app.clone(),
        &head("/probe/storage-array/collection", ""),
        &nameless,
    )
    .await?
    .ok_or("a report naming no probe waited for the rest of it")?;
    assert_eq!(status, 400);
    assert_eq!(
        answer["message"],
        probe_ingest::MISSING_PROBE_ID_OR_KEY_MESSAGE
    );
    assert!(jobs.snapshot().is_empty());

    // The right key, in the headers or at the start of the report: read whole and queued.
    for (path, request) in [
        (
            "/probe/host/collection",
            Request::builder()
                .method(Method::POST)
                .uri("/probe/host/collection")
                .header("x-oneuptime-probe-id", "p-collects")
                .header("x-oneuptime-probe-key", "collecting-probe-key")
                .body(Body::from(r#"{"hosts":[{"name":"db-1"}]}"#))?,
        ),
        (
            "/probe/vmware/collection",
            Request::builder()
                .method(Method::POST)
                .uri("/probe/vmware/collection")
                .header("content-encoding", "gzip")
                .body(Body::from(compressed_report(
                    br#"{"probeId":"p-collects","probeKey":"collecting-probe-key","hosts":[{"name":"db-1"}]}"#,
                )?))?,
        ),
    ] {
        let (status, _, body) = send(&app, request).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {}", String::from_utf8_lossy(&body));
    }
    let queued = jobs.snapshot();
    assert_eq!(queued.len(), 2);
    for job in &queued {
        assert_eq!(job.payload["probeId"], "p-collects");
        assert_eq!(job.payload["collection"]["hosts"][0]["name"], "db-1");
    }
    Ok(())
}

fn compressed_report(report: &[u8]) -> Result<Vec<u8>, std::io::Error> {
    let mut gz = GzEncoder::new(Vec::new(), Compression::fast());
    gz.write_all(report)?;
    gz.finish()
}

/// What a probe or a server's agent sends is unpacked by its route when it is not gzip, and its
/// values are counted there.
#[tokio::test]
async fn a_packed_report_of_too_many_values_is_refused_before_it_is_read() -> TestResult {
    let (state, probe_jobs, _buffer) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let probes = probe_ingest::router(state);
    let (state, monitor_jobs) = MonitorIngestState::in_memory();
    state.register_server_monitor(ServerMonitorRecord {
        monitor_id: "sm-1".to_string(),
        secret_key: "sm-key".to_string(),
        watched_processes: WatchedProcesses::default(),
    });
    let monitors = monitor_ingest::router(state);
    let report = |values: usize| -> Result<Vec<u8>, std::io::Error> {
        let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), Compression::fast());
        let many = vec!["[]"; values].join(",");
        packed.write_all(
            format!(r#"{{"probeId":"p-1","probeKey":"wrong","serverMonitorResponse":{{"processes":[{many}]}}}}"#)
                .as_bytes(),
        )?;
        packed.finish()
    };
    for (app, uri, of_few) in [
        (
            &probes,
            "/probe/response/ingest",
            WRONG_PROBE_ID_OR_KEY_MESSAGE,
        ),
        (&monitors, "/server-monitor/response/ingest/sm-key", ""),
    ] {
        let send_report = |values: usize| -> Result<Request<Body>, Box<dyn std::error::Error>> {
            Ok(Request::builder()
                .method(Method::POST)
                .uri(uri)
                .header("content-type", "application/json")
                .header("content-encoding", "deflate")
                .body(Body::from(report(values)?))?)
        };
        let (_, _, body) = send(app, send_report(10)?).await?;
        let answer = String::from_utf8_lossy(&body);
        assert!(answer.contains(of_few), "{uri}: {answer}");

        let (status, _, body) = send(app, send_report(1_000_000)?).await?;
        let answer = String::from_utf8_lossy(&body);
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{uri}: {answer}");
        assert!(
            answer.contains("The request body holds more than 1,000,000 JSON"),
            "{uri}: {answer}"
        );
    }
    assert!(probe_jobs.snapshot().is_empty());
    assert_eq!(monitor_jobs.snapshot().len(), 1);
    Ok(())
}

/// A report that names its probe in its body has that key checked before the rest of it is read.
#[tokio::test]
async fn a_reports_key_is_checked_before_the_report_is_read() -> TestResult {
    let (state, jobs, _buffer) = ProbeIngestState::in_memory();
    edge_probe(&state);
    let app = probe_ingest::router(state);
    // Nests deeper than a report is read.
    let unread = format!("{}{}", "[".repeat(200), "]".repeat(200));
    let not_json = "Probe body must be valid JSON.";
    for (report, refusal) in [
        (
            format!(r#"{{"results":{unread},"probeId":"p-1","probeKey":"wrong"}}"#),
            WRONG_PROBE_ID_OR_KEY_MESSAGE,
        ),
        (
            format!(r#"{{"results":{unread},"probeId":"p-1","probeKey":"probe-key-1"}}"#),
            not_json,
        ),
        (
            format!(r#"{{"results":{unread},"probeId":1,"probeKey":"probe-key-1"}}"#),
            probe_ingest::MISSING_PROBE_ID_OR_KEY_MESSAGE,
        ),
        (
            "[1]".to_string(),
            probe_ingest::MISSING_PROBE_ID_OR_KEY_MESSAGE,
        ),
        (
            r#"{"probeId":"p-1","probeKey":"probe-key-1""#.to_string(),
            not_json,
        ),
    ] {
        let start: String = report.chars().rev().take(48).collect();
        let request = Request::post("/probe/response/ingest").body(Body::from(report))?;
        let (status, _, body) = send(&app, request).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{start}");
        let answer = serde_json::from_slice::<Value>(&body)?;
        assert_eq!(answer["message"], refusal, "{start}");
    }
    assert!(jobs.snapshot().is_empty());
    Ok(())
}

#[test]
fn parse_probe_report_opening_handles_multibyte_utf8_crossing_4096_boundary() {
    let prefix = r#"{"probeId":"probe-utf8","probeKey":"key-utf8","detail":""#;
    // Place a 3-byte UTF-8 character ('€' = [0xE2, 0x82, 0xAC]) straddling byte 4096 at both
    // split offsets (4095..4098 and 4094..4097).
    for boundary_start in [4094usize, 4095usize] {
        let mut payload = Vec::with_capacity(4200);
        payload.extend_from_slice(prefix.as_bytes());
        let pad_len = boundary_start - payload.len();
        payload.extend(std::iter::repeat_n(b'a', pad_len));
        payload.extend_from_slice("€".as_bytes());
        payload.extend_from_slice(br#"","tail":"ok"}"#);
        assert!(payload.len() > 4096);

        let creds = parse_probe_report_opening(&payload);
        assert_eq!(
            creds
                .as_ref()
                .map(|c| (c.probe_id.as_str(), c.probe_key.as_str())),
            Some(("probe-utf8", "key-utf8")),
            "failed when 3-byte UTF-8 char started at byte {boundary_start}"
        );
    }

    // Invalid UTF-8 bytes earlier in the opening are still rejected.
    let mut invalid = prefix.as_bytes().to_vec();
    invalid.extend_from_slice(&[0xFF, 0xFE]);
    invalid.extend(std::iter::repeat_n(b'a', 4100));
    assert!(parse_probe_report_opening(&invalid).is_none());

    // A short payload (<= 4096 bytes) ending with a truncated multi-byte UTF-8 sequence is rejected.
    let mut truncated_short = prefix.as_bytes().to_vec();
    truncated_short.extend_from_slice(&[0xE2, 0x82]);
    assert!(parse_probe_report_opening(&truncated_short).is_none());
}

/// Regression test for #16416 (`R2-T6-07`): `POST /server-monitor/response/ingest/{secretkey}`
/// MUST verify `secretkey` via `state.keys.find_server` BEFORE reading/decompressing the body
/// or writing into PostgreSQL `ou_jobs` — returning `400` (`Monitor not found.`) for unknown
/// keys even on oversized gzip payloads, and `503` + `Retry-After: 5` on lookup outages.
#[tokio::test]
async fn server_monitor_ingest_verifies_secret_key_before_body_decode_or_queueing() -> TestResult {
    #[derive(Debug)]
    struct FailingServerLookup;

    #[async_trait::async_trait]
    impl ou_ingest::monitor_ingest::MonitorKeyLookup for FailingServerLookup {
        async fn find_incoming(
            &self,
            _secret_key: &str,
        ) -> Result<
            Option<ou_ingest::monitor_ingest::IncomingMonitorAtEdge>,
            ou_ingest::monitor_ingest::LookupError,
        > {
            Err("db down".into())
        }
        async fn signing_secrets(
            &self,
            _monitor: &ou_ingest::monitor_ingest::IncomingMonitorAtEdge,
        ) -> Result<
            Vec<ou_monitor::incoming_signature::SigningSecret>,
            ou_ingest::monitor_ingest::LookupError,
        > {
            Err("db down".into())
        }
        async fn remember_accepted(
            &self,
            _signature: &ou_monitor::incoming_signature::MatchedSignature,
        ) -> ou_monitor::edge::SignatureMemory {
            ou_monitor::edge::SignatureMemory::NotKept
        }
        async fn forget_accepted(&self, _remembered: &ou_cache::LockLease) {}
        async fn record_refusal(
            &self,
            _monitor: &ou_ingest::monitor_ingest::IncomingMonitorAtEdge,
            _decision: &ou_monitor::incoming_secrets::SecretDecision,
        ) {
        }
        async fn find_server(
            &self,
            _secret_key: &str,
        ) -> Result<
            Option<ou_ingest::monitor_ingest::ServerAtEdge>,
            ou_ingest::monitor_ingest::LookupError,
        > {
            Err("valkey/postgres unavailable".into())
        }
        async fn record_server_report(
            &self,
            _monitor: &ou_ingest::monitor_ingest::ServerAtEdge,
            _received_at: chrono::DateTime<Utc>,
        ) {
        }
    }

    let (state, jobs) = MonitorIngestState::in_memory();
    state.register_server_monitor(ServerMonitorRecord {
        monitor_id: "sm-valid".to_string(),
        secret_key: "known-sm-key".to_string(),
        watched_processes: WatchedProcesses::default(),
    });
    let app = monitor_ingest::router(state);

    // 1. Unknown key with an oversized >50 MiB gzip bomb MUST be rejected with 400
    //    (Monitor not found.) BEFORE decompressing the body (would be 413 if decoded first!)
    //    and MUST enqueue zero jobs.
    let mut gz_51m = GzEncoder::new(Vec::new(), Compression::fast());
    gz_51m.write_all(&vec![b'0'; 50 * 1024 * 1024 + 64])?;
    let gz_51m_bytes = gz_51m.finish()?;
    let (status, _, body) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/server-monitor/response/ingest/bogus-attacker-key")
            .header("content-encoding", "gzip")
            .body(Body::from(gz_51m_bytes))?,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        String::from_utf8_lossy(&body)
            .contains(ou_ingest::monitor_ingest::MONITOR_NOT_FOUND_MESSAGE),
        "{}",
        String::from_utf8_lossy(&body)
    );
    assert!(
        jobs.snapshot().is_empty(),
        "unknown server monitor key must enqueue zero jobs"
    );

    // 2. Lookup backend failure returns 503 + Retry-After: 5 and enqueues zero jobs.
    let fail_jobs = Arc::new(ou_ingest::auth::MemoryJobEnqueuer::new());
    let fail_state =
        MonitorIngestState::with_lookup(Arc::new(FailingServerLookup), fail_jobs.clone());
    let fail_app = monitor_ingest::router(fail_state);
    let (status_503, headers_503, _) = send(
        &fail_app,
        Request::builder()
            .method(Method::POST)
            .uri("/server-monitor/response/ingest/known-sm-key")
            .body(Body::from(r#"{"serverMonitorResponse":{}}"#))?,
    )
    .await?;
    assert_eq!(status_503, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        headers_503.get("retry-after").and_then(|v| v.to_str().ok()),
        Some("5")
    );
    assert!(fail_jobs.snapshot().is_empty());
    Ok(())
}

/// Regression test for #21325: `POST /incoming-email/sendgrid/{secret}` must refuse
/// unconfigured (400/503) and wrong-secret (403) requests before reading a single byte
/// of the request body, and enforce the 50 MiB limit once authenticated.
#[tokio::test]
async fn incoming_email_sendgrid_refuses_before_reading_body_and_enforces_limit() -> TestResult {
    let counting_body = |polls: Arc<AtomicUsize>| {
        Body::from_stream(stream::poll_fn(move |_cx| {
            let n = polls.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                std::task::Poll::Ready(Some(Ok::<Bytes, std::io::Error>(Bytes::from_static(
                    b"{\"to\":\"monitor-abc@inbound.oneuptime.com\"}",
                ))))
            } else {
                std::task::Poll::Ready(None)
            }
        }))
    };

    let (state, jobs, _buf) = ProbeIngestState::in_memory();
    let app = probe_ingest::router(state.clone());

    // 1. Missing INBOUND_EMAIL_DOMAIN -> 400 with zero body reads
    let polls_400 = Arc::new(AtomicUsize::new(0));
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-email/sendgrid/any-secret")
            .body(counting_body(Arc::clone(&polls_400)))?,
    )
    .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(
        polls_400.load(Ordering::SeqCst),
        0,
        "unconfigured domain must not read request body"
    );

    // 2. Shipped/placeholder INBOUND_EMAIL_WEBHOOK_SECRET -> 503 with zero body reads
    state.set_inbound_email(
        Some("inbound.oneuptime.com".to_string()),
        Some("secret".to_string()),
    );
    let polls_503 = Arc::new(AtomicUsize::new(0));
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-email/sendgrid/secret")
            .body(counting_body(Arc::clone(&polls_503)))?,
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        polls_503.load(Ordering::SeqCst),
        0,
        "unconfigured webhook secret must not read request body"
    );

    // 3. Wrong path secret -> 403 with zero body reads
    state.set_inbound_email(
        Some("inbound.oneuptime.com".to_string()),
        Some("real-sendgrid-secret-21325".to_string()),
    );
    let polls_403 = Arc::new(AtomicUsize::new(0));
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/probe-ingest/incoming-email/sendgrid/wrong-secret")
            .body(counting_body(Arc::clone(&polls_403)))?,
    )
    .await?;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        polls_403.load(Ordering::SeqCst),
        0,
        "wrong webhook secret must not read request body"
    );

    // 4. Authenticated request with Content-Length over 50 MiB -> 413 without reading body
    let polls_413 = Arc::new(AtomicUsize::new(0));
    let over_limit = (ou_ingest::secondary::LARGE_BODY_LIMIT + 1).to_string();
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-email/sendgrid/real-sendgrid-secret-21325")
            .header("content-length", over_limit)
            .body(counting_body(Arc::clone(&polls_413)))?,
    )
    .await?;
    assert_eq!(st, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(
        polls_413.load(Ordering::SeqCst),
        0,
        "declared Content-Length over 50 MiB must be refused before reading body"
    );

    // 5. Authenticated valid JSON payload reads body and enqueues job
    let polls_200 = Arc::new(AtomicUsize::new(0));
    let (st, _, _) = send(
        &app,
        Request::builder()
            .method(Method::POST)
            .uri("/incoming-email/sendgrid/real-sendgrid-secret-21325")
            .header("content-type", "application/json")
            .body(counting_body(Arc::clone(&polls_200)))?,
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(polls_200.load(Ordering::SeqCst) >= 1);
    assert_eq!(jobs.snapshot().len(), 1);
    Ok(())
}
