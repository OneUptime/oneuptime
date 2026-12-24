//! What a process that only runs jobs - the Helm chart's worker pods, Docker Compose's worker
//! containers - has of telemetry (#18216).

use std::path::Path;
use std::time::Duration;

use ou_app::features::Composition;
use serde_json::json;

use crate::support::{
    compose, composition, image, mounted, on_a_stack_of_its_own, post_json, Services, TestResult,
};

async fn stop(process: &Composition) {
    process.gate.begin_shutdown();
    process.drain_background_tasks(Duration::from_secs(5)).await;
}

/// What its jobs bring goes through the pipeline that a server takes telemetry with. It takes
/// none over its routes, and the port for OTLP over gRPC waits for a service it never names.
#[test]
fn a_workers_jobs_have_the_pipeline_and_its_routes_take_no_telemetry() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let files = image()?;
        for role in ["worker", "critical-worker"] {
            let role = [("APP_ROLE", role)];
            let process = composition(&services, &role).await?;
            let _routes = process.mount().await?;
            assert!(process.otlp_service().is_some(), "{role:?}");
            stop(&process).await;

            let server = compose(&services.env(&role), files.path(), Vec::new()).await?;
            mounted(&server).await?;
            assert!(server.routes.otlp_service().is_none(), "{role:?}");
            for route in ["/otlp/v1/metrics", "/telemetry/otlp/v1/logs"] {
                let answer = post_json(&server.router, route, &json!({}), &[]).await?;
                assert_eq!(answer.status, 404, "{role:?} {route}: {}", answer.body);
            }
            // The test has one thread: this server's jobs would hold up the next one's start.
            server
                .routes
                .drain_background_tasks(Duration::from_secs(5))
                .await;
        }
        Ok(())
    })
}

/// The jobs page people, so they run where the telemetry log cannot be opened. A server that
/// takes telemetry does not start without it.
#[test]
fn a_worker_runs_its_jobs_where_the_telemetry_log_cannot_be_opened() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let env = services.env(&[]);
        let log = env.get("TELEMETRY_WAL_DIR").ok_or("a log's directory")?;
        // The file that a process claims a directory of its own there with.
        std::fs::create_dir(Path::new(log).join(".claims.lock"))?;
        let worker = composition(&services, &[("APP_ROLE", "critical-worker")]).await?;
        let _routes = worker.mount().await?;
        assert!(worker.otlp_service().is_none());
        stop(&worker).await;

        let ingest = composition(&services, &[("APP_ROLE", "ingest")]).await?;
        assert!(ingest.mount().await.is_err());
        Ok(())
    })
}
