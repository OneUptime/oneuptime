//! The platform's routes mount beside a runtime that answers the health and
//! version probes itself, as `ou_runtime::build_runtime_router` does (#13962).

mod common;

use axum::http::{Method, StatusCode};
use axum::routing::get;
use axum::Router;
use common::{send, TestResult};
use ou_domain_platform::state::PlatformDomainState;
use ou_domain_platform::{build_router, build_router_without_probes, PlatformAuth};
use std::sync::Arc;

/// The paths `ou_runtime::build_runtime_router` answers before any app's.
const RUNTIME_PROBES: [&str; 10] = [
    "/status",
    "/status/live",
    "/status/ready",
    "/version",
    "/app-name",
    "/api/status",
    "/api/status/live",
    "/api/status/ready",
    "/api/version",
    "/api/app-name",
];

fn state(app_name: &str) -> Arc<PlatformDomainState> {
    let mut state = PlatformDomainState::in_memory();
    state.config.app_name = app_name.to_string();
    Arc::new(state)
}

#[tokio::test]
async fn the_routes_mount_beside_the_runtimes_probes() -> TestResult {
    for app_name in ["api", "", "status-page"] {
        let runtime = RUNTIME_PROBES.iter().fold(Router::new(), |router, path| {
            router.route(path, get(|| async { "runtime" }))
        });
        let app = runtime.merge(build_router_without_probes(
            state(app_name),
            PlatformAuth::new(common::resolver()),
        ));
        for path in RUNTIME_PROBES {
            let answer = send(&app, Method::GET, path, &[], None).await?;
            assert_eq!(answer.text()?, "runtime", "{app_name}: {path}");
        }
        // The platform's own routes are there.
        let page = send(&app, Method::GET, "/api/status-page/domain", &[], None).await?;
        assert_ne!(page.status, StatusCode::NOT_FOUND, "{app_name}");
        // And none of its probes, under any name.
        for path in ["/status/database", "/status-page/status/database"] {
            let answer = send(&app, Method::GET, path, &[], None).await?;
            assert_eq!(answer.status, StatusCode::NOT_FOUND, "{app_name}: {path}");
        }
    }
    // A server of its own still answers them.
    let alone = build_router(state("status-page"), PlatformAuth::new(common::resolver()));
    for path in [
        "/status/database",
        "/status-page/status/database",
        "/version",
    ] {
        let answer = send(&alone, Method::GET, path, &[], None).await?;
        assert_ne!(answer.status, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}
