//! Live PostgreSQL and Valkey integration tests for `ou-notifications`:
//! - `PgWhatsAppStatusStore` backed by Node's `"WhatsAppLog"` table (monotonic transitions,
//!   statusMessage persistence, `isSendOnItsWay` queued-row detection, webhook end-to-end)
//! - Shared Valkey `CacheRateLimitStore` injected into `NotificationRouterState` for both
//!   `cluster_key` and `push_relay_rate_limits` across two separate router instances
//! - `AuthResolverSessions` backed by `ou_base_api::AuthResolver` (master admin, normal user,
//!   blocked user, invalid token, anonymous, cookie + Bearer)
use crate::router_support::{send, TestResult};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::Utc;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::ValkeyCacheBackend;
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::messaging_push::WhatsAppDeliveryStatus;
use ou_notifications::router::{
    notification_router, AuthResolverSessions, NotificationRouterState, PushRelayRateLimits,
    RequestSession, RequestSessions, RELAY_RATE_LIMIT_PER_ADDRESS,
};
use ou_notifications::whatsapp_store::{
    PgWhatsAppStatusStore, WhatsAppStatusStore, WhatsAppStatusTransition,
};
use ou_security::{
    CacheRateLimitStore, ClusterKeyAuthorization, RateLimitStore, SlackAuthorization,
};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const WHATSAPP_APP_SECRET: &str = "wa-pg-test-secret";

fn meta_status_event(statuses: Value) -> String {
    json!({
        "object": "whatsapp_business_account",
        "entry": [{ "changes": [{ "value": { "statuses": statuses } }] }]
    })
    .to_string()
}

#[tokio::test]
async fn pg_whatsapp_status_store_tracks_monotonic_transitions_and_queued_sends() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'WA Test', 'wa-test')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    let store = Arc::new(PgWhatsAppStatusStore::new(pool.clone()));
    assert!(!store.has_send_on_its_way().await?);

    // 1. A Queued WhatsAppLog row without a whatsAppMessageId counts as on its way.
    let queued_log_id = Uuid::new_v4();
    sqlx::query(
        r#"
        INSERT INTO "WhatsAppLog" (_id, version, "projectId", "toNumber", status, "whatsAppCostInUSDCents")
        VALUES ($1, 1, $2, '+15550001111', 'Queued', 0)
        "#,
    )
    .bind(queued_log_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    assert!(store.has_send_on_its_way().await?);

    // Webhook arrives before Meta responds with message ID -> 503 retry because PG shows queued send!
    let state = Arc::new(NotificationRouterState {
        whatsapp_app_secret: Some(WHATSAPP_APP_SECRET.to_owned()),
        whatsapp_statuses: Arc::clone(&store) as Arc<dyn WhatsAppStatusStore>,
        ..NotificationRouterState::default()
    });
    let app = notification_router(Arc::clone(&state));
    let now_ts = Utc::now().timestamp().to_string();
    let early_body =
        meta_status_event(json!([{ "id": "wamid.pg.1", "status": "sent", "timestamp": now_ts }]));
    let early_sig = sign_oneuptime_webhook(WHATSAPP_APP_SECRET, early_body.as_bytes());
    let early_req = Request::builder()
        .method("POST")
        .uri("/whatsapp/webhook")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-hub-signature-256", early_sig)
        .body(Body::from(early_body))?;
    let early_reply = send(&app, early_req).await?;
    assert_eq!(early_reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(early_reply.json()?, json!({ "retry": true, "updated": 0 }));

    // 2. Meta took it, and its log says how Meta calls it: none is on its way any more.
    sqlx::query(
        r#"UPDATE "WhatsAppLog" SET status = 'Sent', "whatsAppMessageId" = 'wamid.pg.1'
           WHERE _id = $1"#,
    )
    .bind(queued_log_id)
    .execute(&pool)
    .await?;
    assert!(!store.has_send_on_its_way().await?);
    assert_eq!(
        store.get_status("wamid.pg.1").await?,
        Some(WhatsAppDeliveryStatus::Sent)
    );

    // 3. Meta delivers webhook -> transitions Sent -> Delivered -> Read, refuses downgrade to Sent/Delivered.
    let delivered_body = meta_status_event(json!([{
        "id": "wamid.pg.1",
        "status": "delivered",
        "timestamp": now_ts,
        "conversation": { "id": "conv-123", "origin": { "type": "utility" } }
    }]));
    let delivered_sig = sign_oneuptime_webhook(WHATSAPP_APP_SECRET, delivered_body.as_bytes());
    let req = Request::builder()
        .method("POST")
        .uri("/whatsapp/webhook")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-hub-signature-256", delivered_sig)
        .body(Body::from(delivered_body))?;
    let reply = send(&app, req).await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "updated": 1 }));
    assert_eq!(
        store.get_status("wamid.pg.1").await?,
        Some(WhatsAppDeliveryStatus::Delivered)
    );

    // Check statusMessage was persisted in WhatsAppLog.
    let (db_status, db_msg): (String, Option<String>) =
        sqlx::query_as(r#"SELECT status, "statusMessage" FROM "WhatsAppLog" WHERE _id = $1"#)
            .bind(queued_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(db_status, "Delivered");
    assert!(db_msg
        .as_deref()
        .is_some_and(|m| m.contains("Status: delivered") && m.contains("Conversation: conv-123")));

    // Out-of-order downgrade to Sent is rejected as Stale.
    assert_eq!(
        store
            .transition_status("wamid.pg.1", WhatsAppDeliveryStatus::Sent, None)
            .await?,
        WhatsAppStatusTransition::Stale
    );
    // Delivered -> Read succeeds, then Read -> Delivered/Failed is rejected.
    // What it moved from, whose message it is and when it was sent, for OneUptime Health >
    // Delivery and `notification.delivery.duration`.
    let moved = store
        .transition_status("wamid.pg.1", WhatsAppDeliveryStatus::Read, None)
        .await?;
    let WhatsAppStatusTransition::Updated(moved) = moved else {
        return Err(format!("not moved: {moved:?}").into());
    };
    assert!(moved.created_at.is_some(), "{moved:?}");
    assert_eq!(
        moved,
        ou_notifications::WhatsAppStatusMoved {
            from: Some(WhatsAppDeliveryStatus::Delivered),
            project_id: Some(project_id),
            page: None,
            created_at: moved.created_at,
        }
    );
    assert_eq!(
        store
            .transition_status("wamid.pg.1", WhatsAppDeliveryStatus::Failed, None)
            .await?,
        WhatsAppStatusTransition::Stale
    );
    assert_eq!(
        store
            .transition_status("wamid.unknown", WhatsAppDeliveryStatus::Sent, None)
            .await?,
        WhatsAppStatusTransition::NotFound
    );

    // 4. One that Meta refused, or that went out six minutes ago, is not on its way either.
    for (status, minutes) in [("Error", 0), ("Queued", 6)] {
        sqlx::query(
            r#"INSERT INTO "WhatsAppLog" (
                   _id, version, "projectId", "toNumber", status, "whatsAppCostInUSDCents",
                   "createdAt"
               ) VALUES ($1, 1, $2, '+15550001111', $3, 0, NOW() - make_interval(mins => $4))"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(status)
        .bind(minutes)
        .execute(&pool)
        .await?;
        assert!(!store.has_send_on_its_way().await?, "{status}, {minutes}");
    }

    Ok(())
}

#[tokio::test]
async fn shared_valkey_rate_limit_store_coordinates_push_relay_and_cluster_key_across_replicas(
) -> TestResult {
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let rate_limit_store: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(valkey));
    let prefix = format!("test-notif-{}:", Uuid::new_v4().simple());
    let secret = format!("cluster-secret-{}", Uuid::new_v4().simple());

    // Two independent router instances ("replica A" and "replica B") sharing one Valkey store.
    let make_replica = || {
        let state = NotificationRouterState {
            cluster_key: ClusterKeyAuthorization::in_memory(Some(&secret), "unused"),
            push_relay_server_enabled: true,
            push_relay_rate_limits: PushRelayRateLimits::with_rate_limit_store_and_prefix(
                Arc::clone(&rate_limit_store),
                prefix.clone(),
            ),
            ..NotificationRouterState::default()
        };
        assert!(state.push_relay_rate_limits.send.has_shared_store());
        assert!(state.push_relay_rate_limits.receipts.has_shared_store());
        notification_router(Arc::new(state))
    };

    let replica_a = make_replica();
    let replica_b = make_replica();

    let client_ip = "203.0.113.88";
    let page = json!({
        "to": "ExponentPushToken[valkey-shared-test]",
        "title": "Incident",
        "body": "Down",
    });

    // Send half the quota to replica A and half to replica B -> all reach handler (400: no Expo token).
    let half = RELAY_RATE_LIMIT_PER_ADDRESS / 2;
    for _ in 0..half {
        let req = Request::builder()
            .method("POST")
            .uri("/push-relay/send")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", client_ip)
            .body(Body::from(page.to_string()))?;
        assert_eq!(send(&replica_a, req).await?.status, StatusCode::BAD_REQUEST);
    }
    for _ in 0..(RELAY_RATE_LIMIT_PER_ADDRESS - half) {
        let req = Request::builder()
            .method("POST")
            .uri("/push-relay/send")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", client_ip)
            .body(Body::from(page.to_string()))?;
        assert_eq!(send(&replica_b, req).await?.status, StatusCode::BAD_REQUEST);
    }

    // The 61st request to replica A is rejected with 429 because Valkey counted both replicas!
    let req = Request::builder()
        .method("POST")
        .uri("/push-relay/send")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", client_ip)
        .body(Body::from(page.to_string()))?;
    assert_eq!(
        send(&replica_a, req).await?.status,
        StatusCode::TOO_MANY_REQUESTS
    );

    // Cluster key auth accepts the configured secret on both replicas.
    let valid_req = Request::builder()
        .method("POST")
        .uri("/call-and-sms-gateway/test")
        .header(header::CONTENT_TYPE, "application/json")
        .header(CLUSTER_KEY_HEADER, secret.as_str())
        .body(Body::from("{}"))?;
    // Passes the cluster-key middleware and reaches the handler, which has no gateway to test.
    let valid_reply = send(&replica_b, valid_req).await?;
    assert_eq!(valid_reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        valid_reply.error()?,
        "Call and SMS gateway is not configured."
    );

    Ok(())
}

#[tokio::test]
async fn auth_resolver_sessions_authenticates_master_admin_user_blocked_and_invalid() -> TestResult
{
    let resolver = Arc::new(InMemoryAuthResolver::new("test-jwt-secret"));
    let master_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let blocked_id = Uuid::new_v4().to_string();
    resolver.block_user(&blocked_id);

    let master_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: master_id.clone(),
        session_id: Some("sess-1".to_owned()),
        is_master_admin: true,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;
    let user_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.clone(),
        session_id: Some("sess-2".to_owned()),
        is_master_admin: false,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;
    let blocked_jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: blocked_id.clone(),
        session_id: Some("sess-3".to_owned()),
        is_master_admin: true,
        exp: Some(Utc::now().timestamp() + 3600),
    })?;

    let sessions = AuthResolverSessions::new(Arc::clone(&resolver) as Arc<dyn AuthResolver>);

    // 1. No token -> RequestSession::None
    let empty_headers = axum::http::HeaderMap::new();
    assert_eq!(
        sessions.read(&empty_headers).await,
        Ok(RequestSession::None)
    );

    // 2. Invalid token -> RequestSession::Invalid
    let mut bad_headers = axum::http::HeaderMap::new();
    bad_headers.insert(header::AUTHORIZATION, "Bearer not.a.jwt".parse()?);
    assert_eq!(
        sessions.read(&bad_headers).await,
        Ok(RequestSession::Invalid)
    );

    // 3. Master admin via Bearer -> User { is_master_admin: true }
    let mut master_headers = axum::http::HeaderMap::new();
    master_headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {master_jwt}").parse()?,
    );
    assert_eq!(
        sessions.read(&master_headers).await,
        Ok(RequestSession::User {
            is_master_admin: true
        })
    );

    // 4. Non-master user via user-token cookie -> User { is_master_admin: false }
    let mut cookie_headers = axum::http::HeaderMap::new();
    cookie_headers.insert(header::COOKIE, format!("user-token={user_jwt}").parse()?);
    assert_eq!(
        sessions.read(&cookie_headers).await,
        Ok(RequestSession::User {
            is_master_admin: false
        })
    );

    // 5. Blocked user -> RequestSession::Blocked
    let mut blocked_headers = axum::http::HeaderMap::new();
    blocked_headers.insert(
        header::AUTHORIZATION,
        format!("Bearer {blocked_jwt}").parse()?,
    );
    assert_eq!(
        sessions.read(&blocked_headers).await,
        Ok(RequestSession::Blocked)
    );

    // 6. Router integration: /api/admin/email/send-test enforces master admin via with_auth_resolver.
    let state = Arc::new(
        NotificationRouterState::default()
            .with_auth_resolver(Arc::clone(&resolver) as Arc<dyn AuthResolver>),
    );
    let app = notification_router(state);

    // Regular user is rejected with OneUptime's NotAuthorizedException (422).
    let user_req = Request::builder()
        .method("POST")
        .uri("/api/admin/email/send-test")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, format!("user-token={user_jwt}"))
        .body(Body::from(
            json!({ "subject": "Hi", "message": "Hello", "testEmail": "a@example.com" })
                .to_string(),
        ))?;
    let user_reply = send(&app, user_req).await?;
    assert_eq!(user_reply.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        user_reply.json()?["message"],
        "Unauthorized: Only master admins can perform this action."
    );

    // Master admin passes auth and reaches validation/mail service (400 if subject missing).
    let master_req = Request::builder()
        .method("POST")
        .uri("/api/admin/email/send-test")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {master_jwt}"))
        .body(Body::from(json!({}).to_string()))?;
    assert_eq!(
        send(&app, master_req).await?.status,
        StatusCode::BAD_REQUEST
    );

    Ok(())
}

#[tokio::test]
async fn shared_valkey_rate_limit_store_coordinates_slack_replay_guard_across_replicas(
) -> TestResult {
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let rate_limit_store: Arc<dyn RateLimitStore> = Arc::new(CacheRateLimitStore::new(valkey));
    let slack_secret = format!("slack-valkey-secret-{}", Uuid::new_v4().simple());
    let cluster_secret = format!("cluster-secret-{}", Uuid::new_v4().simple());

    let make_replica = || {
        let state = NotificationRouterState {
            slack_signing_secret: Some(slack_secret.clone()),
            ..NotificationRouterState::default()
        }
        .with_shared_rate_limit_store(
            ClusterKeyAuthorization::in_memory(Some(&cluster_secret), "unused"),
            Arc::clone(&rate_limit_store),
        );
        notification_router(Arc::new(state))
    };

    let replica_a = make_replica();
    let replica_b = make_replica();

    let now = Utc::now().timestamp();
    let body = format!(
        r#"{{"type":"event_callback","event":{{"type":"app_mention","event_id":"ev-{}"}}}}"#,
        Uuid::new_v4().simple()
    );
    let sig = SlackAuthorization::sign_body(&slack_secret, now, body.as_bytes());

    let req_a = Request::builder()
        .method("POST")
        .uri("/api/slack/events")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-slack-request-timestamp", now.to_string())
        .header("x-slack-signature", &sig)
        .body(Body::from(body.clone()))?;
    let reply_a = send(&replica_a, req_a).await?;
    assert_eq!(reply_a.status, StatusCode::OK);
    assert_eq!(reply_a.json()?, json!({ "ok": true }));

    // Replaying the exact same Slack delivery against replica B is deduplicated via Valkey
    // and short-circuits with an empty 200 OK.
    let req_b = Request::builder()
        .method("POST")
        .uri("/api/slack/events")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-slack-request-timestamp", now.to_string())
        .header("x-slack-signature", &sig)
        .body(Body::from(body))?;
    let reply_b = send(&replica_b, req_b).await?;
    assert_eq!(reply_b.status, StatusCode::OK);
    assert!(
        reply_b.body.is_empty(),
        "Valkey cross-replica replay must return empty 200 OK, got: {:?}",
        reply_b.body
    );

    Ok(())
}
