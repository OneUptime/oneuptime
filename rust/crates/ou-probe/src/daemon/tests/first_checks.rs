//! The first checks of a probe that has just started.

use super::*;
use crate::monitors::ping::PingProgram;
use crate::test_support::{loopback_ssrf_policy, write_script};

/// The probe knows by then that it cannot ping, and reports no host offline that is up.
#[tokio::test]
async fn the_first_ping_check_of_a_probe_that_cannot_ping_connects_to_port_80() -> TestResult {
    let dir = tempfile::tempdir()?;
    // The system refuses every ping, after a moment.
    let refused = "sleep 0.3\necho 'ping: socket: Operation not permitted' >&2\nexit 2";
    let ping = write_script(dir.path(), "ping", refused)?;
    let host = TcpListener::bind("127.0.0.1:0").await?;
    let port = host.local_addr()?.port();
    let monitor = json!({
        "_id": "mon-1",
        "projectId": "proj-1",
        "monitorType": "Ping",
        "monitorSteps": { "monitorStepsInstanceArray": [{
            "id": "step-1",
            "monitorDestination": { "_type": "IP", "value": "127.0.0.1" }
        }] }
    });
    let reported = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&reported);
    let app = Router::new()
        .route("/probe-ingest/alive", post(|| async { Json(json!({})) }))
        .route(
            "/probe-ingest/monitor/list",
            post(move || async move { Json(json!([monitor])) }),
        )
        .route(
            "/probe-ingest/probe/response/ingest-batch",
            post(move |Json(body): Json<Value>| async move {
                let results = body["probeMonitorResponses"].as_array().cloned();
                record.lock().extend(results.unwrap_or_default());
                Json(json!({ "ok": true }))
            }),
        );
    let cfg = daemon_config(&format!("http://{}", serve(app).await?), &[])?;
    let exec = executor_asking(&cfg, Vec::new())
        .with_ssrf_policy(loopback_ssrf_policy())
        .with_ping_program(PingProgram::in_dir(dir.path(), Duration::from_secs(5)))
        .with_icmp_capability(IcmpCapability::looking_at(vec![ping]).with_fallback_port(port));
    let daemon = ProbeDaemon::new(cfg)?
        .with_executor(exec)
        .with_intervals(Duration::from_millis(5), Duration::from_secs(60))
        .with_passive_receivers(false);
    let (runtime, shutdown) = runtime_and_shutdown();
    let gate = runtime.gate().clone();
    let run = tokio::spawn(daemon.run_with_shutdown(runtime, shutdown.subscribe()));
    wait_until(&|| !reported.lock().is_empty()).await?;
    shutdown.trigger(&gate);
    joined(run).await??;

    let first = reported.lock().first().cloned().unwrap_or_default();
    assert_eq!(first["isOnline"], true, "{first}");
    assert_eq!(first["pingFallback"]["port"], port, "{first}");
    Ok(())
}
