//! The platform's routes mount beside a runtime that answers the health and
//! version probes itself, as `ou_runtime::build_runtime_router` does, and
//! beside frontends and models' routes of their own, as ou-app's are (#13962).
use crate::common;
use crate::common::{send, TestResult};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::routing::{get, put};
use axum::Router;
use ou_domain_platform::state::PlatformDomainState;
use ou_domain_platform::{
    build_api_router, build_router, build_router_without_probes, PlatformAuth,
};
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

/// Under a server whose frontends answer the status pages' and public
/// dashboards' feeds, only the routes under `/api` mount, beside the models'
/// own: a model's `PUT` and `DELETE /:id` take the segment some of the
/// platform's actions are named in, and each finds its own route.
#[tokio::test]
async fn the_api_routes_mount_beside_the_frontends_and_the_models_routes() -> TestResult {
    let models = ["/detection-rule", "/security-watchlist", "/security-block"];
    let crud = models.iter().fold(Router::new(), |router, model| {
        router.route(
            &format!("/api{model}/{{id}}"),
            put(|| async { "model" }).delete(|| async { "model" }),
        )
    });
    let app = crud
        .merge(build_api_router(
            state("api"),
            PlatformAuth::new(common::resolver()),
        ))
        .fallback(|request: Request| async move { format!("frontend {}", request.uri().path()) });

    for path in [
        "/rss",
        "/llms.txt",
        "/status-page/p1/rss",
        "/status-page/p1/llms.txt",
        "/public-dashboard/d1/llms.txt",
    ] {
        let answer = send(&app, Method::GET, path, &[], None).await?;
        assert_eq!(answer.text()?, format!("frontend {path}"));
    }
    let page = send(&app, Method::GET, "/api/status-page/domain", &[], None).await?;
    assert_ne!(page.status, StatusCode::NOT_FOUND);

    for (model, action) in models.iter().zip(["retrohunt", "import", "check"]) {
        for method in [Method::PUT, Method::DELETE] {
            let record = send(&app, method, &format!("/api{model}/r1"), &[], None).await?;
            assert_eq!(record.text()?, "model", "{model}");
        }
        // Refused for want of a credential, as Node refuses it first.
        let uri = format!("/api{model}/{action}");
        let refused = send(&app, Method::POST, &uri, &[], None).await?;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED, "{uri}");
    }
    Ok(())
}
