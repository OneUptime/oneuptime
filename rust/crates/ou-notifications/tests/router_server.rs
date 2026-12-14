//! The notification routes a server mounts (#13848): those that answer as Node's routes
//! do and keep nothing in memory that Node keeps in its tables - `/email/send`, the
//! master admin's broadcast emails and the push relay - at the root and under
//! `/api/notification`, and none of the rest until each is ported.

mod router_support;

use axum::http::StatusCode;
use ou_notifications::router::admin_email::ACCESS_TOKEN_REQUIRED_MESSAGE;
use ou_notifications::router::{server_notification_router, NotificationRouterState};
use router_support::{post_json, Reply, TestResult};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn a_server_mounts_email_the_broadcast_emails_and_the_push_relay() -> TestResult {
    let app = server_notification_router(Arc::new(NotificationRouterState {
        push_relay_server_enabled: true,
        ..NotificationRouterState::default()
    }));
    for prefix in ["", "/api/notification"] {
        // Only OneUptime's own services may send, with the cluster key.
        let reply = post_json(&app, &format!("{prefix}/email/send"), &json!({})).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{prefix}");
        assert!(
            reply.json()?["message"]
                .as_str()
                .is_some_and(|message| message.starts_with("Cluster key not found.")),
            "{prefix}"
        );
        // Only a master admin, as Node's MasterAdminAuthorization lets through.
        for path in [
            "/broadcast-email/send-test",
            "/broadcast-email/send-to-all-users",
        ] {
            assert_refused_without_a_session(
                &post_json(&app, &format!("{prefix}{path}"), &json!({})).await?,
            )?;
        }
        let reply = post_json(&app, &format!("{prefix}/push-relay/send"), &json!({})).await?;
        assert_ne!(reply.status, StatusCode::NOT_FOUND, "{prefix}");
    }
    for path in [
        "/api/admin/email/send-test",
        "/api/admin/email/send-to-all-users",
    ] {
        assert_refused_without_a_session(&post_json(&app, path, &json!({})).await?)?;
    }
    Ok(())
}

fn assert_refused_without_a_session(reply: &Reply) -> TestResult {
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);
    assert_eq!(reply.json()?["message"], ACCESS_TOKEN_REQUIRED_MESSAGE);
    Ok(())
}

#[tokio::test]
async fn the_routes_not_ported_yet_are_not_mounted() -> TestResult {
    let app = server_notification_router(Arc::new(NotificationRouterState::default()));
    for path in [
        "/sms/send",
        "/call/make-call",
        "/whatsapp/send",
        "/whatsapp/webhook",
        "/telegram/send",
        "/telegram/webhook",
        "/webhook/send",
        "/email/events/sendgrid",
        "/smtp-config/test",
        "/server-test/send",
        "/api/slack/events",
    ] {
        for prefix in ["", "/api/notification"] {
            let reply = post_json(&app, &format!("{prefix}{path}"), &json!({})).await?;
            assert_eq!(reply.status, StatusCode::NOT_FOUND, "{prefix}{path}");
        }
    }
    Ok(())
}
