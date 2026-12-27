//! The platform's routes mount beside the runtime's status checks, the frontends and the models'
//! routes of their own, as ou-app's are (#13962).
use crate::common;
use crate::common::{send, TestResult};
use axum::extract::Request;
use axum::http::{Method, StatusCode};
use axum::routing::put;
use axum::Router;
use ou_domain_platform::state::PlatformDomainState;
use ou_domain_platform::{build_api_router, PlatformAuth};
use std::sync::Arc;

/// Only routes under `/api` mount, beside the models' own: a model's `PUT` and `DELETE /:id`
/// take the segment some of the platform's actions are named in, and each finds its own route.
/// What the runtime and the frontends answer is left to them.
#[tokio::test]
async fn the_routes_mount_beside_the_runtime_the_frontends_and_the_models_routes() -> TestResult {
    let models = ["/detection-rule", "/security-watchlist", "/security-block"];
    let crud = models.iter().fold(Router::new(), |router, model| {
        router.route(
            &format!("/api{model}/{{id}}"),
            put(|| async { "model" }).delete(|| async { "model" }),
        )
    });
    let app = crud
        .merge(build_api_router(
            Arc::new(PlatformDomainState::in_memory()),
            PlatformAuth::new(common::resolver()),
        ))
        .fallback(|request: Request| async move { format!("another's {}", request.uri().path()) });

    for path in [
        "/status",
        "/api/status/ready",
        "/api/status/database",
        "/version",
        "/api/app-name",
        "/rss",
        "/llms.txt",
        "/status-page/p1/rss",
        "/status-page/p1/llms.txt",
        "/public-dashboard/d1/llms.txt",
    ] {
        let answer = send(&app, Method::GET, path, &[], None).await?;
        assert_eq!(answer.text()?, format!("another's {path}"));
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
