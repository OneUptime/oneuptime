//! Live PostgreSQL and Valkey integration tests for `ou-notifications`:
//! - `PgWhatsAppStatusStore` backed by Node's `"WhatsAppLog"` table (monotonic transitions,
//!   statusMessage persistence, `isSendOnItsWay` queued-row detection, webhook end-to-end)
//! - Shared Valkey `CacheRateLimitStore` injected into `NotificationRouterState` for both
//!   `cluster_key` and `push_relay_rate_limits` across two separate router instances
//! - `AuthResolverSessions` backed by `ou_base_api::AuthResolver` (master admin, normal user,
//!   blocked user, invalid token, anonymous, cookie + Bearer)
use crate::router_support::{keyed_router, post_json, send, FakeProvider, TestResult};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use chrono::Utc;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
use ou_cache::ValkeyCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::cluster_key::CLUSTER_KEY_HEADER;
use ou_http_kit::{sign_oneuptime_webhook, AllowlistEntry, SsrfPolicy};
use ou_notifications::messaging_push::{WhatsAppClient, WhatsAppDeliveryStatus};
use ou_notifications::router::{
    notification_router, AuthResolverSessions, NotificationRouterState, PushRelayRateLimits,
    RequestSession, RequestSessions, RELAY_RATE_LIMIT_PER_ADDRESS,
};
use ou_notifications::whatsapp_store::{
    PgWhatsAppStatusStore, WhatsAppSentRecord, WhatsAppStatusStore, WhatsAppStatusTransition,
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

    // 2. record_sent attaches Meta's message ID and moves row to Sent; queued send clears.
    store
        .record_sent(&WhatsAppSentRecord {
            message_id: "wamid.pg.1",
            status: WhatsAppDeliveryStatus::Sent,
            whats_app_log_id: Some(queued_log_id),
            project_id: Some(project_id),
            to_number: Some("+15550001111"),
            from_number: Some("+15550009999"),
            message_text: Some("Alert"),
            ..WhatsAppSentRecord::minimal("wamid.pg.1", WhatsAppDeliveryStatus::Sent)
        })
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

    // 4. End-to-end /whatsapp/send with project_id inserts a WhatsAppLog row directly.
    let meta =
        FakeProvider::start(StatusCode::OK, r#"{"messages":[{"id":"wamid.pg.direct"}]}"#).await?;
    let send_state = Arc::new(NotificationRouterState {
        whatsapp_client: Some(Arc::new(WhatsAppClient::new(&meta.base_url))),
        whatsapp_access_token: Some("EAAG-test".to_owned()),
        whatsapp_phone_number_id: Some("1098765432".to_owned()),
        whatsapp_statuses: Arc::clone(&store) as Arc<dyn WhatsAppStatusStore>,
        ..NotificationRouterState::default()
    });
    let keyed_app = keyed_router(send_state);
    let reply = post_json(
        &keyed_app,
        "/whatsapp/send",
        &json!({
            "to": "+15557654321",
            "template_name": "alert_tpl",
            "language_code": "en",
            "template_text": "Alert: {{1}}",
            "ordered_param_names": ["summary"],
            "variables": { "summary": "API down" },
            "project_id": project_id,
        }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        store.get_status("wamid.pg.direct").await?,
        Some(WhatsAppDeliveryStatus::Sent)
    );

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
        .uri("/whatsapp/send")
        .header(header::CONTENT_TYPE, "application/json")
        .header(CLUSTER_KEY_HEADER, secret.as_str())
        .body(Body::from(
            json!({
                "phone_number_id": "1",
                "access_token": "tok",
                "to": "+15551234567",
                "template_name": "t",
                "language_code": "en",
                "template_text": "hi",
                "ordered_param_names": [],
                "variables": {}
            })
            .to_string(),
        ))?;
    // Passes cluster-key middleware and reaches handler (400 BadData because whatsapp_client is None).
    let valid_reply = send(&replica_b, valid_req).await?;
    assert_eq!(valid_reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        valid_reply.error()?,
        "WhatsApp is not configured on this server."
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

#[tokio::test]
async fn a4_t3_13_and_14_webhook_and_whatsapp_send_logs_certificates_redaction_cost_and_timeline(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let exec_log_id = Uuid::new_v4();
    let user_on_call_log_id = Uuid::new_v4();
    let timeline_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               _id, name, slug, "isFeatureFlagMonitorGroupsEnabled", "isBlocked",
               "smsOrCallCurrentBalanceInUSDCents", "enableSmsNotifications",
               "enableCallNotifications", "enableWhatsAppNotifications", version
           ) VALUES ($1, 'A4 Webhook/WA', $2, FALSE, FALSE, 5000, TRUE, TRUE, TRUE, 1)"#,
    )
    .bind(project_id)
    .bind(format!("a4-wh-wa-{project_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (_id, email, name, slug, version) VALUES ($1, $2, 'Alice', $3, 1)"#,
    )
    .bind(user_id)
    .bind(format!("alice-{user_id}@example.test"))
    .bind(format!("alice-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" (_id, "projectId", name, slug, version)
           VALUES ($1, $2, 'Primary', $3, 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("primary-{policy_id}"))
    .execute(&pool)
    .await?;
    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               _id, "projectId", "onCallDutyPolicyId", status, "statusMessage",
               "userNotificationEventType", version
           ) VALUES ($1, $2, $3, 'Executing', 'running', 'IncidentCreated', 1)"#,
    )
    .bind(exec_log_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               _id, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               status, "statusMessage", "userNotificationEventType", version
           ) VALUES ($1, $2, $3, $4, 'Executing', 'running', 'IncidentCreated', 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               _id, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId",
               "userId", status, "statusMessage", "userNotificationEventType", version
           ) VALUES ($1, $2, $3, $4, $5, $6, 'Executing', 'running', 'IncidentCreated', 1)"#,
    )
    .bind(user_on_call_log_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline" (
               _id, "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId",
               "userNotificationLogId", "userId", status, "statusMessage",
               "userNotificationEventType", "isAcknowledged", version
           ) VALUES ($1, $2, $3, $4, $5, $6, $7, 'Sending', 'dispatching', 'IncidentCreated', FALSE, 1)"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .bind(user_on_call_log_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    let inc_state_id = Uuid::new_v4();
    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (_id, "projectId", name, slug, color, "order", "isCreatedState", version)
           VALUES ($1, $2, 'Investigating', $3, '#f59e0b', 1, TRUE, 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("inv-{inc_state_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (_id, "projectId", name, slug, color, "order", version)
           VALUES ($1, $2, 'Sev1', $3, '#ef4444', 1, 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("sev-{inc_sev_id}"))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" (
               _id, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId", version
           ) VALUES ($1, $2, 'API Down', $3, $4, $5, 1)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state_id)
    .bind(inc_sev_id)
    .execute(&pool)
    .await?;

    let fake =
        FakeProvider::start(StatusCode::OK, r#"{"messages":[{"id":"wamid.a4t314"}]}"#).await?;
    let fake_addr = fake.base_url.clone();
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };

    let state = NotificationRouterState {
        webhook_ssrf_policy: ssrf,
        webhook_retry_delays: [std::time::Duration::from_millis(1); 2],
        whatsapp_client: Some(Arc::new(WhatsAppClient::new(fake_addr.clone()))),
        whatsapp_access_token: Some("wa-tok".to_owned()),
        whatsapp_phone_number_id: Some("100200300".to_owned()),
        whatsapp_statuses: Arc::new(ou_notifications::PgWhatsAppStatusStore::new(pool.clone())),
        project_sends: Some(Arc::new(
            ou_notifications::project_messaging::ProjectSendChecks::new(
                pool.clone(),
                Arc::new(ou_notifications::email_store::PgEmailStore::new(
                    Arc::clone(&service),
                )),
                true,
                ou_notifications::project_messaging::MessagingCostConfig {
                    whatsapp_default_cents: 12,
                    ..Default::default()
                },
            ),
        )),
        ..NotificationRouterState::default()
    }
    .with_pg_stores(pool.clone(), service, None);
    let app = keyed_router(Arc::new(state));

    // 1. A4-T3-13: invalid CA PEM is rejected AND writes masked WebhookLog!
    let bad_cert_resp = post_json(
        &app,
        "/webhook/send",
        &json!({
            "url": format!("{fake_addr}/hooks/secret-token-123"),
            "eventType": "incident.created",
            "payload": { "hello": "world" },
            "projectId": project_id,
            "incidentId": incident_id,
            "certificates": { "caCertificate": "not-a-pem" }
        }),
    )
    .await?;
    assert_eq!(bad_cert_resp.status, StatusCode::BAD_REQUEST);

    // 2. A4-T3-13: valid webhook send writes masked WebhookLog + updates UserOnCallLogTimeline!
    let ok_resp = post_json(
        &app,
        "/webhook/send",
        &json!({
            "url": format!("{fake_addr}/hooks/secret-token-123"),
            "eventType": "incident.created",
            "payload": { "incident": "API Down" },
            "projectId": project_id,
            "incidentId": incident_id,
            "onCallPolicyId": policy_id,
            "userOnCallLogTimelineId": timeline_id,
            "certificates": { "allowSelfSignedCertificates": true }
        }),
    )
    .await?;
    assert_eq!(ok_resp.status, StatusCode::OK);

    let wh_rows: Vec<(String, String, Option<Uuid>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "webhookUrl", status, "incidentId", "onCallDutyPolicyId"
           FROM "WebhookLog"
           WHERE "projectId" = $1
           ORDER BY "createdAt" ASC"#,
    )
    .bind(project_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(wh_rows.len(), 2);
    assert!(!wh_rows[0].0.contains("secret-token-123"));
    assert_eq!(wh_rows[0].1, "Error");
    assert!(!wh_rows[1].0.contains("secret-token-123"));
    assert_eq!(wh_rows[1].1, "Success");
    assert_eq!(wh_rows[1].2, Some(incident_id));
    assert_eq!(wh_rows[1].3, Some(policy_id));

    let tl_status: String =
        sqlx::query_scalar(r#"SELECT status FROM "UserOnCallLogTimeline" WHERE _id = $1"#)
            .bind(timeline_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tl_status, "Sent");

    // 3. A4-T3-14: WhatsApp send with isSensitive=true redacts messageText, persists actual cost,
    //    and records correlation IDs on WhatsAppLog!
    let wa_resp = post_json(
        &app,
        "/whatsapp/send",
        &json!({
            "to": "+15551234567",
            "templateName": "oneuptime_otp",
            "templateText": "Your secret OTP code is 998877",
            "isSensitive": true,
            "projectId": project_id,
            "incidentId": incident_id,
            "userId": user_id,
            "onCallPolicyId": policy_id,
            "userOnCallLogTimelineId": timeline_id
        }),
    )
    .await?;
    assert_eq!(wa_resp.status, StatusCode::OK);

    type WhatsAppLogCheckRow = (
        Option<String>,
        i32,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
        Option<Uuid>,
    );
    let (msg_text, cost_cents, wa_inc, wa_user, wa_pol, wa_tl): WhatsAppLogCheckRow =
        sqlx::query_as(
            r#"SELECT "messageText", "whatsAppCostInUSDCents", "incidentId", "userId",
                  "onCallDutyPolicyId", "userOnCallLogTimelineId"
           FROM "WhatsAppLog"
           WHERE "projectId" = $1
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(
        msg_text.as_deref(),
        Some("This message is sensitive and is not logged.")
    );
    assert_eq!(
        cost_cents, 12,
        "expected billed WhatsApp cost 12 cents, got {cost_cents}"
    );
    assert_eq!(wa_inc, Some(incident_id));
    assert_eq!(wa_user, Some(user_id));
    assert_eq!(wa_pol, Some(policy_id));
    assert_eq!(wa_tl, Some(timeline_id));

    Ok(())
}
