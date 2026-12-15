//! The routes only OneUptime's own services call answer only a request that names the
//! installation's cluster key, as Node's `ClusterKeyAuthorization` guards them; the
//! routes providers call are signed by them instead, and need none.

mod router_support;

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_notifications::router::{notification_router, NotificationRouterState};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use router_support::{send, Reply, TestResult};
use serde_json::{json, Value};
use std::sync::Arc;

const GUARDED: [&str; 13] = [
    "/email/send",
    "/sms/send",
    "/call/make-call",
    "/call/twiml",
    "/call-and-sms-gateway/send",
    "/call-and-sms-gateway/test",
    "/phone-number/internal/release",
    "/telegram/send",
    "/whatsapp/send",
    "/webhook/send",
    "/api/slack/send",
    "/api/microsoft-teams/send",
    "/api/microsoft-teams/webhook",
];

/// This installation's `ONEUPTIME_SECRET`, made at run time.
fn secret() -> String {
    ["notification", "router", "test", "secret", "value"].join("-")
}

fn state() -> NotificationRouterState {
    NotificationRouterState {
        cluster_key: Arc::new(ClusterKeyAuthorization::new(
            Some(secret()),
            "unused-token-signing-key",
            Arc::new(WrongClusterKeyLimit::new(Arc::new(
                InMemoryRateLimitStore::new(),
            ))),
            ClientIpResolver::default(),
        )),
        ..NotificationRouterState::default()
    }
}

/// Every guarded route, under both mounts the core routes are served at.
fn guarded_paths() -> Vec<String> {
    let mut paths = Vec::new();
    for path in GUARDED {
        paths.push(path.to_owned());
        if !path.starts_with("/api/") {
            paths.push(format!("/api/notification{path}"));
        }
    }
    paths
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

fn refusal(reply: &Reply) -> Result<Value, serde_json::Error> {
    reply.json()
}

#[tokio::test]
async fn a_route_only_oneuptime_calls_refuses_a_request_without_the_key() -> TestResult {
    let app = notification_router(Arc::new(state()));
    let not_found = json!({
        "message": format!(
            "Cluster key not found. OneUptime's services send it in the \"{CLUSTER_KEY_HEADER}\" request header."
        )
    });

    for path in guarded_paths() {
        let reply = post(&app, &path, None).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(refusal(&reply)?, not_found, "{path}");

        let reply = post(&app, &path, Some("not-the-key")).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{path}");
        assert_eq!(
            refusal(&reply)?,
            json!({ "message": "Invalid cluster key provided" }),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_installations_key_reaches_the_route() -> TestResult {
    let app = notification_router(Arc::new(state()));

    for path in guarded_paths() {
        let reply = post(&app, &path, Some(&secret())).await?;
        // Past the guard: the route reads the request itself.
        assert_ne!(
            reply
                .json()
                .ok()
                .and_then(|body| body.get("message").cloned()),
            Some(json!("Invalid cluster key provided")),
            "{path}"
        );
        assert_ne!(reply.status, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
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
        "/phone-number/release",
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

#[tokio::test]
async fn the_routes_providers_call_need_no_key() -> TestResult {
    let app = notification_router(Arc::new(state()));

    for path in [
        "/email/events/sendgrid",
        "/telegram/webhook",
        "/whatsapp/webhook",
        "/incoming-call/voice",
        "/incoming-call/webhook",
        "/call/gather-input",
        "/api/slack/events",
        "/api/notification/push-relay/send",
    ] {
        let reply = post(&app, path, None).await?;
        assert!(
            !reply.text().contains("Cluster key not found"),
            "{path}: {}",
            reply.text()
        );
    }
    Ok(())
}
