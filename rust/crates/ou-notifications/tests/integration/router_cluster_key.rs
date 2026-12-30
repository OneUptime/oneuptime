//! What the installation's cluster key opens of the notifications' routes, and what it does
//! not. That each route OneUptime's own services alone call is behind its check is asked of
//! the composed server (`ou-app`'s `internal_routes`).
use crate::router_support::{send, Reply, TestResult};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_security::ClusterKeyAuthorization;
use std::sync::Arc;

/// This installation's `ONEUPTIME_SECRET`, made at run time.
fn secret() -> String {
    ["notification", "router", "test", "secret", "value"].join("-")
}

fn state() -> NotificationRouterState {
    NotificationRouterState {
        cluster_key: ClusterKeyAuthorization::in_memory(Some(&secret()), "unused"),
        ..NotificationRouterState::default()
    }
}

async fn post(
    app: &axum::Router,
    path: &str,
    key: Option<&str>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        request = request.header(CLUSTER_KEY_HEADER, key);
    }
    send(app, request.body(Body::from("{}"))?).await
}

#[tokio::test]
async fn by_default_no_key_opens_a_guarded_route() -> TestResult {
    let app = notification_router(Arc::new(NotificationRouterState::default()));

    for key in [None, Some("secret"), Some(secret().as_str())] {
        let reply = post(&app, "/email/send", key).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{key:?}");
    }
    Ok(())
}

#[tokio::test]
async fn user_and_master_admin_routes_refuse_cluster_key_only_callers() -> TestResult {
    let app = notification_router(Arc::new(state()));
    for path in [
        "/smtp-config/test",
        "/phone-number/search",
        "/phone-number/purchase",
        "/phone-number/assign-existing",
        "/server-test/email",
        "/server-test/sms",
        "/server-test/call",
        "/server-test/push",
        "/server-test/send",
        "/subscriber-notification-preview/preview",
        "/subscriber-notification-preview/send-test",
    ] {
        // Carrying the cluster key without a user session is refused as unauthenticated (401).
        let reply = post(&app, path, Some(&secret())).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "{path}");
    }
    Ok(())
}
