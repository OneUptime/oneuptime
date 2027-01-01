//! The ingest's job backlog, read from a real `ou_jobs` table: what the
//! autoscaler reads at `/telemetry/metrics/queue-size`, counted as Node's
//! `Queue.getQueueBacklogSize` counts its queue.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use ou_ingest::auth::{JobEnqueuer, MemoryIngestBuffer, PgJobEnqueuer, TelemetryState};
use ou_ingest::monitor_ingest::{IncomingRequestMonitorPolicy, ServerMonitorRecord};
use ou_ingest::probe_ingest::{self, ProbeIngestState, ProbeRecord};
use ou_ingest::secondary;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_monitor::server_process_watch::WatchedProcesses;
use ou_testkit::TestPgDatabase;
use ou_workers::{build_metrics_router, QueueBacklogProvider, WorkerError};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn answer_of(
    app: axum::Router,
    req: Request<Body>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let resp = app.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.into_body().collect().await?.to_bytes();
    Ok(serde_json::from_slice(&bytes)?)
}

#[tokio::test]
async fn the_backlog_is_the_ingest_jobs_still_waiting_for_a_worker() -> TestResult {
    let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
    let pool = db.connect().await?;
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;
    let enqueuer = PgJobEnqueuer::new(pool.clone());
    assert_eq!(enqueuer.backlog_size().await?, 0);

    for n in 0..5 {
        let job = EnqueueJob::new("MonitorIngest", json!({ "n": n }));
        enqueuer.enqueue(&job).await?;
    }
    // One a worker holds: capacity being served, not demand.
    queue
        .claim_next("MonitorIngest", "worker-a", Duration::from_secs(60))
        .await?
        .ok_or("a job to hold")?;
    // One done.
    let done = queue
        .claim_next("MonitorIngest", "worker-b", Duration::from_secs(60))
        .await?
        .ok_or("a job to finish")?;
    assert!(queue.ack(done.id, "worker-b").await?);
    // One failed, waiting out its backoff: delayed, still to be done.
    let failed = queue
        .claim_next("MonitorIngest", "worker-c", Duration::from_secs(60))
        .await?
        .ok_or("a job to fail")?;
    queue
        .nack(
            failed.id,
            "worker-c",
            "try again",
            Duration::from_secs(60),
            Duration::from_secs(60),
        )
        .await?;
    // One sent later, on another ingest queue.
    let mut later = EnqueueJob::new("probe-offline-report", json!({}));
    later.delay = Duration::from_secs(3600);
    enqueuer.enqueue(&later).await?;
    // Another tier's queue, which its own endpoint counts.
    enqueuer
        .enqueue(&EnqueueJob::new("Worker", json!({})))
        .await?;

    // Two waiting, the retry and the one sent later.
    assert_eq!(enqueuer.backlog_size().await?, 4);

    let pg: Arc<dyn JobEnqueuer> = Arc::new(enqueuer);
    let (mut telemetry, ..) = TelemetryState::in_memory();
    telemetry.job_enqueuer = pg.clone();
    let req = Request::builder()
        .method(Method::GET)
        .uri("/telemetry/metrics/queue-size")
        .body(Body::empty())?;
    let answer = answer_of(secondary::router(telemetry.clone()), req).await?;
    assert_eq!(answer, json!({ "queueSize": 4 }));

    let probes = ProbeIngestState::new(pg, Arc::new(MemoryIngestBuffer::new()));
    let probe_key = concat!("probe", "-key-", "backlog");
    probes.register_probe(ProbeRecord {
        id: "probe-backlog".to_string(),
        key: probe_key.to_string(),
        project_id: None,
        name: "p".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/probe-ingest/metrics/queue-size")
        .header("content-type", "application/json")
        .body(Body::from(
            json!({ "probeId": "probe-backlog", "probeKey": probe_key }).to_string(),
        ))?;
    let answer = answer_of(probe_ingest::router(probes), req).await?;
    assert_eq!(answer, json!({ "queueSize": 4 }));
    Ok(())
}

#[tokio::test]
async fn every_job_the_routes_queue_is_on_a_queue_the_backlog_counts() -> TestResult {
    // The in-memory queue counts as Postgres does; a route that queued on a
    // queue the backlog leaves out would make the two counts differ.
    let (state, jobs, _buffer) = ProbeIngestState::in_memory();
    let probe_key = concat!("probe", "-key-", "routes");
    state.register_probe(ProbeRecord {
        id: "probe-routes".to_string(),
        key: probe_key.to_string(),
        project_id: Some("proj-1".to_string()),
        name: "p".to_string(),
        description: None,
        is_global_probe: false,
        last_alive: None,
    });
    state.set_inbound_email(
        Some("inbound.example.com".to_string()),
        Some(concat!("inbound", "-hook-", "secret").to_string()),
    );
    let app = probe_ingest::router(state);
    let with_key = |extra: Value| -> String {
        let mut body = extra.as_object().cloned().unwrap_or_default();
        body.insert("probeId".to_string(), json!("probe-routes"));
        body.insert("probeKey".to_string(), json!(probe_key));
        Value::Object(body).to_string()
    };
    let mut routes: Vec<(String, String)> = [
        ("/probe/status-report/offline", json!({"statusReport": {}})),
        (
            "/probe/response/ingest",
            json!({"probeMonitorResponse": {}}),
        ),
        (
            "/probe/response/ingest-batch",
            json!({"probeMonitorResponses": [{}]}),
        ),
        ("/probe/snmp-trap", json!({"snmpTrap": {}})),
        ("/probe/snmp-trap/batch", json!({"snmpTraps": [{}]})),
        ("/probe/response/monitor-test-ingest/t-1", json!({})),
        ("/probe/network-device/response/ingest", json!({})),
        (
            "/probe/network-device/response/ingest-batch",
            json!({"responses": [{}]}),
        ),
        (
            "/probe/network-device-diagnostic/response/ingest",
            json!({}),
        ),
        (
            "/probe/packet-capture/capability",
            json!({ "packetCaptureCapability": { "isEnabled": false } }),
        ),
        (
            "/probe/packet-capture/response/ingest",
            json!({
                "packetCaptureId": "33333333-3333-4333-8333-333333333333",
                "status": "Failed"
            }),
        ),
        ("/probe/openstack/checks/report", json!({})),
        ("/probe/data-security/result", json!({})),
        ("/probe/data-observability/result", json!({})),
    ]
    .into_iter()
    .map(|(uri, extra)| (uri.to_string(), with_key(extra)))
    .collect();
    for kind in ["host", "vmware", "xcp-ng", "storage-array", "openstack"] {
        routes.push((format!("/probe/{kind}/collection"), with_key(json!({}))));
        routes.push((format!("/probe/{kind}/test"), with_key(json!({}))));
    }
    routes.push((
        format!(
            "/incoming-email/sendgrid/{}",
            concat!("inbound", "-hook-", "secret")
        ),
        json!({"to": "monitor-1@inbound.example.com", "from": "a@b.c"}).to_string(),
    ));
    for (uri, body) in routes {
        let req = Request::builder()
            .method(Method::POST)
            .uri(&uri)
            .header("content-type", "application/json")
            .body(Body::from(body))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    }

    let (monitors, monitor_jobs) = ou_ingest::monitor_ingest::MonitorIngestState::in_memory();
    monitors.register_server_monitor(ServerMonitorRecord {
        monitor_id: "sm-backlog-1".to_string(),
        secret_key: "sm-key".to_string(),
        watched_processes: WatchedProcesses::default(),
    });
    monitors.register_incoming_monitor(IncomingRequestMonitorPolicy {
        monitor_id: "ir-backlog-1".to_string(),
        secret_key: "ir-key".to_string(),
        require_secret: false,
        project_secrets: Vec::new(),
    });
    let app = ou_ingest::monitor_ingest::router(monitors);
    for uri in [
        "/server-monitor/response/ingest/sm-key",
        "/incoming-request/ir-key",
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("content-type", "application/json")
            .body(Body::from("{}"))?;
        let resp = app.clone().oneshot(req).await?;
        assert_eq!(resp.status(), StatusCode::OK, "{uri}");
    }

    let queued = jobs.snapshot().len() + monitor_jobs.snapshot().len();
    let counted = jobs.backlog_size().await? + monitor_jobs.backlog_size().await?;
    assert_eq!(counted, u64::try_from(queued)?);
    // Every queue the backlog counts is one a route queues on.
    let mut seen: Vec<String> = jobs
        .snapshot()
        .into_iter()
        .chain(monitor_jobs.snapshot())
        .map(|job| job.queue)
        .collect();
    seen.sort();
    seen.dedup();
    let mut listed: Vec<String> = ou_ingest::auth::INGEST_JOB_QUEUES
        .iter()
        .map(ToString::to_string)
        .collect();
    listed.sort();
    assert_eq!(seen, listed);
    Ok(())
}

/// The backlog of the queues the process takes jobs from, as the worker
/// runtime counts it.
#[derive(Debug)]
struct ProcessBacklog(u64);

#[async_trait]
impl QueueBacklogProvider for ProcessBacklog {
    async fn backlog_size(&self) -> Result<u64, WorkerError> {
        Ok(self.0)
    }
}

#[tokio::test]
async fn the_root_queue_size_is_the_processs_and_telemetrys_is_under_telemetry() -> TestResult {
    // Node mounts the App's own /metrics/queue-size at the root before any
    // feature set (AppMetricsAPI), so telemetry's, mounted at
    // ["/telemetry", "/"], answers under /telemetry alone. The worker
    // runtime's metrics router serves the root path beside the ingest's.
    let (telemetry, _keys, _buffer, jobs, _oidc) = TelemetryState::in_memory();
    jobs.enqueue(&EnqueueJob::new("MonitorIngest", json!({})))
        .await?;
    let app = secondary::router(telemetry).merge(build_metrics_router(Arc::new(ProcessBacklog(7))));
    for (uri, queue_size) in [
        ("/metrics/queue-size", 7),
        ("/worker/metrics/queue-size", 7),
        ("/telemetry/metrics/queue-size", 1),
    ] {
        let req = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .body(Body::empty())?;
        let answer = answer_of(app.clone(), req).await?;
        assert_eq!(answer, json!({ "queueSize": queue_size }), "{uri}");
    }

    // Alone, the ingest's routers leave the root path to the process.
    let req = Request::builder()
        .method(Method::GET)
        .uri("/metrics/queue-size")
        .body(Body::empty())?;
    let (telemetry, ..) = TelemetryState::in_memory();
    let resp = secondary::router(telemetry).oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    Ok(())
}
