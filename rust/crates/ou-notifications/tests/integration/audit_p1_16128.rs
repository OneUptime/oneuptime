//! Integration tests for #16128 (CLOUD-10):
//! - Teams `messageReaction` Bot webhook + `MicrosoftTeamsReactionNotes` Graph sync (no bogus or duplicate notes)
//! - Atomic `CacheKeypadReplayGuard::claim_once` under concurrency (Valkey + LocalCacheBackend)
//! - Fail-closed Plivo answer webhook when auth tokens are empty
//! - Cross-instance email event deduplication backed by Valkey (`SET NX PX`)
//! - Twilio SMS / Call / AMD status callbacks returning 500 when primary DB writes fail

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{KeyPair, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::{STANDARD as BASE64_STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use md5::{Digest as _, Md5};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::microsoft_teams_reaction_notes::MicrosoftTeamsReactionNotes;
use ou_notifications::router::alt_callbacks::{AltProviderCallbackSecrets, SinchVoiceAppSecret};
use ou_notifications::router::{
    CacheKeypadReplayGuard, EmailEventSecrets, KeypadReplayGuard, NotificationRouterState,
};
use ou_notifications::teams::{
    BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
};
use ou_notifications::voice_sms::{compute_twilio_signature, TwilioClient};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::TeamsAppCredentials;
use serde_json::json;
use sha2::Sha256;
use sqlx::{PgPool, Row};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::router_support::{
    delete_with_headers, post_json, router, send, FakeProvider, TestAuthFixture, TestResult,
};
use crate::slack_teams_home_and_bot_posts_pg::save_all_notes;

const BOT_APP_ID: &str = "11111111-2222-3333-4444-555555555555";
const TEAMS_TENANT: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
const TEAMS_TEAM_ID: &str = "team-graph-uuid-1";
const TEAMS_CHANNEL_ID: &str = "19:incident-notes@thread.tacv2";
const RESPONDER_AAD_ID: &str = "aad-responder-16128";

async fn bot_keys() -> Result<(RsaKeyPair, FakeProvider, FakeProvider), Box<dyn std::error::Error>>
{
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_key = key_pair.public_key();
    let jwks = json!({
        "keys": [{
            "kid": "bot-key-16128",
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"]
        }]
    });
    let jwks_srv = FakeProvider::start(StatusCode::OK, &jwks.to_string()).await?;
    let openid_srv = FakeProvider::start(
        StatusCode::OK,
        &json!({ "jwks_uri": format!("{}/keys", jwks_srv.base_url) }).to_string(),
    )
    .await?;
    Ok((key_pair, openid_srv, jwks_srv))
}

fn sign_bot_jwt(key_pair: &RsaKeyPair) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now().timestamp();
    let header = json!({ "alg": "RS256", "kid": "bot-key-16128", "typ": "JWT" });
    let claims = json!({
        "iss": "https://api.botframework.com",
        "aud": BOT_APP_ID,
        "exp": now + 600,
        "nbf": now - 60,
        "serviceurl": "https://smba.trafficmanager.net/teams/"
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        signing_input.as_bytes(),
        &mut sig,
    )?;
    Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig)))
}

async fn seed_project_and_user(pool: &PgPool) -> Result<(Uuid, Uuid), sqlx::Error> {
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Acme', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("acme-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, true, NOW(), NOW())"#,
    )
    .bind(user_id)
    .bind(format!("u-{}@acme.test", user_id.simple()))
    .bind(format!("u-{}", user_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Responders', $3, NOW(), NOW())"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("team-{}", team_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
               "isBlockPermission", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(pool)
    .await?;
    Ok((project_id, user_id))
}

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ))
}

#[tokio::test]
async fn teams_message_reaction_webhook_does_not_create_bogus_or_duplicate_notes_with_sync(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id) = seed_project_and_user(&pool).await?;
    let service = pg_service(&pool);

    // Seed IncidentState, IncidentSeverity, and an open public Incident watched in Teams.
    let state_id = Uuid::new_v4();
    let severity_id = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isCreatedState", "isResolvedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Investigating', $3, '#ef4444', 1, true, false, NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("is-{}", state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project_id)
    .bind(format!("isev-{}", severity_id.simple()))
    .execute(&pool)
    .await?;
    let channels_json = json!([{
        "id": TEAMS_CHANNEL_ID,
        "name": "incident-notes",
        "workspaceType": "MicrosoftTeams",
        "teamId": TEAMS_TEAM_ID,
    }]);
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "postUpdatesToWorkspaceChannels",
               "isPrivate", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Checkout outage', $3, $4, $5, $6, false, NOW(), NOW())"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .bind(&channels_json)
    .execute(&pool)
    .await?;

    // Start fake Microsoft Entra + Graph + Bot Connector server.
    let now_iso = Utc::now().to_rfc3339();
    let graph_messages = json!({
        "value": [
            {
                "id": "msg-private-1",
                "createdDateTime": now_iso,
                "from": { "user": { "id": RESPONDER_AAD_ID, "displayName": "Ana" } },
                "body": { "contentType": "text", "content": "Root cause isolated to shard 4." },
                "reactions": [{
                    "reactionType": "📌",
                    "createdDateTime": now_iso,
                    "user": { "user": { "id": RESPONDER_AAD_ID, "displayName": "Ana" } }
                }],
                "replies": []
            },
            {
                "id": "msg-public-2",
                "createdDateTime": now_iso,
                "from": { "user": { "id": RESPONDER_AAD_ID, "displayName": "Ana" } },
                "body": { "contentType": "text", "content": "Mitigation deployed; monitoring recovery." },
                "reactions": [{
                    "reactionType": "📣",
                    "createdDateTime": now_iso,
                    "user": { "user": { "id": RESPONDER_AAD_ID, "displayName": "Ana" } }
                }],
                "replies": []
            }
        ]
    });
    let graph_messages_clone = graph_messages.clone();
    let mock_ms = Router::new()
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async { Json(json!({ "access_token": "mock-token", "expires_in": 3600 })) }),
        )
        .route(
            "/v1.0/teams/{team}/channels/{channel}/messages",
            get(move || {
                let payload = graph_messages_clone.clone();
                async move { Json(payload) }
            }),
        )
        .route(
            "/v3/conversations/{conv}/activities",
            post(|| async { Json(json!({ "id": "bot-reply-1" })) }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let mock_base = format!("http://{}", listener.local_addr()?);
    let mock_task = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_ms).await;
    });

    // Connect project & responder to Microsoft Teams.
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "workspaceType",
               "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'MicrosoftTeams', $3, 'encrypted-app-tok', $4, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(TEAMS_TENANT)
    .bind(json!({
        "tenantId": TEAMS_TENANT,
        "serviceUrl": mock_base,
        "adminConsentGranted": true,
        "installedTeams": { TEAMS_TEAM_ID: { "aadGroupId": TEAMS_TEAM_ID, "serviceUrl": mock_base } }
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
               "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'MicrosoftTeams', $4, 'user-tok', '{}'::jsonb, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .bind(RESPONDER_AAD_ID)
    .execute(&pool)
    .await?;

    // 1. Send Bot Framework `messageReaction` webhooks for 📌 and 📣.
    let (key_pair, openid, _jwks) = bot_keys().await?;
    let verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        BOT_APP_ID,
        Some(format!("{}/openid", openid.base_url)),
    );
    let app = router(
        NotificationRouterState {
            bot_verifier: Some(Arc::new(verifier)),
            teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
                MicrosoftTeamsCloud::Commercial,
                false,
            ))),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );
    let jwt = sign_bot_jwt(&key_pair)?;
    for (emoji, reply_id) in [("📌", "msg-private-1"), ("📣", "msg-public-2")] {
        let activity = json!({
            "type": "messageReaction",
            "channelId": "msteams",
            "serviceUrl": mock_base,
            "from": { "id": format!("29:{RESPONDER_AAD_ID}"), "aadObjectId": RESPONDER_AAD_ID },
            "conversation": { "id": TEAMS_CHANNEL_ID, "tenantId": TEAMS_TENANT },
            "replyToId": reply_id,
            "reactionsAdded": [{ "type": emoji }]
        });
        let req = Request::builder()
            .method("POST")
            .uri("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(activity.to_string()))?;
        let resp = send(&app, req).await?;
        assert_eq!(resp.status, StatusCode::OK);
    }

    // Webhook must NOT create bogus "Saved Teams reaction note" rows!
    let private_after_webhook: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    let public_after_webhook: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncidentPublicNote" WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        private_after_webhook, 0,
        "messageReaction webhook must not save bogus private notes"
    );
    assert_eq!(public_after_webhook, 0);

    // 2. Read the channels as the job does: exactly 1 private and 1 public note are saved, with real text.
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(mock_base.clone());
    teams_client.graph_origin_override = Some(mock_base.clone());
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_teams_client(teams_client)
        .with_teams_app(TeamsAppCredentials {
            client_id: Some(BOT_APP_ID.to_owned()),
            client_secret: Some("bot-secret".to_owned()),
            tenant_id: None,
        });
    let claims = Arc::new(LocalCacheBackend::new(1024));
    let sync = MicrosoftTeamsReactionNotes::new(
        pool.clone(),
        Arc::clone(&service),
        claims,
        posts,
        "https://oneuptime.com/dashboard",
        "OneUptime",
    );
    let first_saved = save_all_notes(&sync).await?;
    assert_eq!(first_saved, 2);

    // Second pass produces zero duplicates.
    let second_saved = save_all_notes(&sync).await?;
    assert_eq!(second_saved, 0);

    let private_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "note", "postedFromSlackMessageId" FROM "IncidentInternalNote"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(private_rows.len(), 1);
    assert!(
        private_rows[0]
            .0
            .contains("Root cause isolated to shard 4."),
        "private note must hold real Graph message text: {}",
        private_rows[0].0
    );
    assert_eq!(
        private_rows[0].1.as_deref(),
        Some(format!("{TEAMS_CHANNEL_ID}:msg-private-1").as_str())
    );

    let public_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "note", "postedFromSlackMessageId" FROM "IncidentPublicNote"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(public_rows.len(), 1);
    assert!(
        public_rows[0]
            .0
            .contains("Mitigation deployed; monitoring recovery."),
        "public note must hold real Graph message text: {}",
        public_rows[0].0
    );
    assert_eq!(
        public_rows[0].1.as_deref(),
        Some(format!("{TEAMS_CHANNEL_ID}:msg-public-2").as_str())
    );

    mock_task.abort();
    Ok(())
}

#[tokio::test]
async fn keypad_replay_guard_claims_once_atomically_under_concurrency_on_valkey_and_local_cache(
) -> TestResult {
    // 1. Concurrency test on real Valkey (SET NX PX via as_valkey()).
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let prefix = format!("ou-notif-keypad-test-{}", Uuid::new_v4().simple());
    let token = format!("keypad-tok-{}", Uuid::new_v4());
    let guard = Arc::new(CacheKeypadReplayGuard::new(
        Arc::clone(&valkey) as Arc<dyn CacheBackend>,
        prefix.clone(),
    ));

    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut handles = Vec::new();
    for _ in 0..16 {
        let guard = Arc::clone(&guard);
        let barrier = Arc::clone(&barrier);
        let token = token.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            guard.claim_once(&token, Duration::from_secs(60)).await
        }));
    }
    let mut won = 0usize;
    for h in handles {
        if h.await?? {
            won += 1;
        }
    }
    // Clean up our prefixed Valkey key before asserting.
    let fp = ou_crypto::sha256_hex(token.as_bytes());
    let _ = valkey
        .delete(&format!("{prefix}:oncall-keypad-used:{fp}"))
        .await;
    assert_eq!(
        won, 1,
        "exactly one concurrent claim_once must succeed against Valkey"
    );

    // 2. Concurrency test on in-process LocalCacheBackend fallback.
    let local = Arc::new(LocalCacheBackend::new(1024));
    let local_guard = Arc::new(CacheKeypadReplayGuard::new(
        local as Arc<dyn CacheBackend>,
        "local-test",
    ));
    let barrier = Arc::new(tokio::sync::Barrier::new(16));
    let mut handles = Vec::new();
    for _ in 0..16 {
        let guard = Arc::clone(&local_guard);
        let barrier = Arc::clone(&barrier);
        let token = token.clone();
        handles.push(tokio::spawn(async move {
            barrier.wait().await;
            guard.claim_once(&token, Duration::from_secs(60)).await
        }));
    }
    let mut local_won = 0usize;
    for h in handles {
        if h.await?? {
            local_won += 1;
        }
    }
    assert_eq!(
        local_won, 1,
        "exactly one concurrent claim_once must succeed against LocalCacheBackend"
    );
    Ok(())
}

#[tokio::test]
async fn plivo_answer_webhook_fails_closed_when_auth_tokens_are_empty() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, _) = seed_project_and_user(&pool).await?;
    let call_log_id = Uuid::new_v4();
    let cb_token = "valid-plivo-callback-token";
    sqlx::query(
        r#"INSERT INTO "CallLog" ("_id", "version", "projectId", "toNumber", "fromNumber",
               "callData", "status", "statusCallbackToken", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, '+15550001111', '+15550002222', '{"message":"Alert"}'::jsonb,
                   'Initiated', $3, NOW(), NOW())"#,
    )
    .bind(call_log_id)
    .bind(project_id)
    .bind(cb_token)
    .execute(&pool)
    .await?;

    let service = pg_service(&pool);
    let app = router(
        NotificationRouterState {
            alt_callback_secrets: AltProviderCallbackSecrets {
                plivo_auth_tokens: vec![],
                ..AltProviderCallbackSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool, service, None),
    );

    let req = Request::builder()
        .method("POST")
        .uri(format!(
            "/api/notification/call/plivo-answer/{call_log_id}/{cb_token}"
        ))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("CallUUID=123"))?;
    let reply = send(&app, req).await?;
    assert_eq!(
        reply.status,
        StatusCode::FORBIDDEN,
        "Plivo answer webhook must fail closed when no Plivo auth tokens are configured"
    );
    assert!(reply.text().contains("invalid plivo signature"));
    Ok(())
}

#[tokio::test]
async fn email_event_dedupe_is_shared_across_instances_via_valkey() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let (project_id, _) = seed_project_and_user(&pool).await?;

    let email_log_id = Uuid::new_v4();
    let msg_id = format!("dedupe-{}@mg.acme.test", Uuid::new_v4().simple());
    let recipient = "oncall@acme.test";
    sqlx::query(
        r#"INSERT INTO "EmailLog" ("_id", "version", "projectId", "toEmail", "fromEmail",
               "subject", "status", "providerMessageId", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'alerts@acme.test', 'Alert', 'Success', $4, NOW(), NOW())"#,
    )
    .bind(email_log_id)
    .bind(project_id)
    .bind(recipient)
    .bind(&msg_id)
    .execute(&pool)
    .await?;

    let signing_key = "mailgun-test-signing-key";
    let build_router = || {
        let svc = pg_service(&pool);
        router(
            NotificationRouterState {
                email_event_secrets: EmailEventSecrets {
                    mailgun_signing_key: Some(signing_key.to_owned()),
                    ..EmailEventSecrets::default()
                },
                ..NotificationRouterState::default()
            }
            .with_pg_stores(
                pool.clone(),
                svc,
                Some(Arc::clone(&valkey) as Arc<dyn CacheBackend>),
            ),
        )
    };
    let router_a = build_router();
    let router_b = build_router();

    let ts = Utc::now().timestamp().to_string();
    let tok = "mg-tok-16128";
    let mut mac = Hmac::<Sha256>::new_from_slice(signing_key.as_bytes())?;
    mac.update(format!("{ts}{tok}").as_bytes());
    let sig = hex::encode(mac.finalize().into_bytes());
    let body = json!({
        "signature": { "timestamp": ts, "token": tok, "signature": sig },
        "event-data": {
            "event": "failed",
            "severity": "permanent",
            "recipient": recipient,
            "message": { "headers": { "message-id": msg_id } },
            "delivery-status": { "code": 550, "message": "User unknown" }
        }
    })
    .to_string();

    let dedupe_raw = format!("mailgun:Bounced:{msg_id}:{recipient}");
    let dedupe_key = format!(
        "email-event-dedupe:{}",
        ou_crypto::sha256_hex(dedupe_raw.as_bytes())
    );

    // Instance A receives the event and updates EmailLog to Bounced.
    let resp_a = send(
        &router_a,
        Request::builder()
            .method("POST")
            .uri("/api/notification/email/events/mailgun")
            .header("content-type", "application/json")
            .body(Body::from(body.clone()))?,
    )
    .await?;
    assert_eq!(resp_a.status, StatusCode::OK);
    let status_after_a: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "EmailLog" WHERE "_id" = $1"#)
            .bind(email_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(status_after_a, "Bounced");

    // Reset EmailLog back to Success to verify Instance B actually skips the DB write via Valkey dedupe.
    sqlx::query(r#"UPDATE "EmailLog" SET "status" = 'Success' WHERE "_id" = $1"#)
        .bind(email_log_id)
        .execute(&pool)
        .await?;

    let resp_b = send(
        &router_b,
        Request::builder()
            .method("POST")
            .uri("/api/notification/email/events/mailgun")
            .header("content-type", "application/json")
            .body(Body::from(body))?,
    )
    .await?;
    assert_eq!(resp_b.status, StatusCode::OK);
    let status_after_b: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "EmailLog" WHERE "_id" = $1"#)
            .bind(email_log_id)
            .fetch_one(&pool)
            .await?;
    let valkey_had_key = valkey.get(&dedupe_key).await?.is_some();
    let _ = valkey.delete(&dedupe_key).await;

    assert!(
        valkey_had_key,
        "dedupe key should have been persisted in Valkey"
    );
    assert_eq!(
        status_after_b, "Success",
        "Instance B must deduplicate the event via Valkey and skip duplicate DB update"
    );
    Ok(())
}

#[tokio::test]
async fn twilio_status_callbacks_return_500_when_primary_db_write_fails() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, _) = seed_project_and_user(&pool).await?;
    let sms_log_id = Uuid::new_v4();
    let call_log_id = Uuid::new_v4();
    let cb_token = "twilio-db-fail-token";
    let auth_token = "twilio-secret-auth-token";

    sqlx::query(
        r#"INSERT INTO "SmsLog" ("_id", "version", "projectId", "toNumber", "fromNumber",
               "smsText", "status", "statusCallbackToken", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, '+15550001111', '+15550002222', 'Alert', 'Sent', $3, NOW(), NOW())"#,
    )
    .bind(sms_log_id)
    .bind(project_id)
    .bind(cb_token)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CallLog" ("_id", "version", "projectId", "toNumber", "fromNumber",
               "callData", "status", "statusCallbackToken", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, '+15550001111', '+15550002222', '{}'::jsonb, 'Calling', $3, NOW(), NOW())"#,
    )
    .bind(call_log_id)
    .bind(project_id)
    .bind(cb_token)
    .execute(&pool)
    .await?;

    // Install triggers that fail every UPDATE on SmsLog and CallLog to simulate DB write errors.
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_update_for_test() RETURNS trigger AS $$
           BEGIN
               RAISE EXCEPTION 'simulated db failure';
           END;
           $$ LANGUAGE plpgsql;"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER fail_sms_log_update BEFORE UPDATE ON "SmsLog"
           FOR EACH ROW EXECUTE FUNCTION fail_update_for_test();"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER fail_call_log_update BEFORE UPDATE ON "CallLog"
           FOR EACH ROW EXECUTE FUNCTION fail_update_for_test();"#,
    )
    .execute(&pool)
    .await?;

    let service = pg_service(&pool);
    let public_base = "https://oneuptime.test";
    let app = router(
        NotificationRouterState {
            twilio_webhook_auth_token: Some(auth_token.to_owned()),
            twilio_public_base_url: public_base.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), service, None),
    );

    // 1. Twilio SMS status callback returns 500 on SmsLog UPDATE failure.
    let sms_path = format!("/api/notification/sms/status-callback/{sms_log_id}/{cb_token}");
    let sms_url = format!("{public_base}/notification/sms/status-callback/{sms_log_id}/{cb_token}");
    let mut sms_params = BTreeMap::new();
    sms_params.insert("MessageStatus".to_owned(), vec!["delivered".to_owned()]);
    let sms_sig = compute_twilio_signature(auth_token, &sms_url, &sms_params);
    let sms_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(&sms_path)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-twilio-signature", sms_sig)
            .body(Body::from("MessageStatus=delivered"))?,
    )
    .await?;
    assert_eq!(
        sms_resp.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Twilio SMS callback must propagate SmsLog DB write failures as 500"
    );

    // 2. Twilio Call status callback returns 500 on CallLog UPDATE failure.
    let call_path = format!("/api/notification/call/status-callback/{call_log_id}/{cb_token}");
    let call_url =
        format!("{public_base}/notification/call/status-callback/{call_log_id}/{cb_token}");
    let mut call_params = BTreeMap::new();
    call_params.insert("CallStatus".to_owned(), vec!["completed".to_owned()]);
    let call_sig = compute_twilio_signature(auth_token, &call_url, &call_params);
    let call_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(&call_path)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-twilio-signature", call_sig)
            .body(Body::from("CallStatus=completed"))?,
    )
    .await?;
    assert_eq!(
        call_resp.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Twilio Call callback must propagate CallLog DB write failures as 500"
    );

    // 3. Twilio AMD callback returns 500 on CallLog UPDATE failure.
    let amd_path = format!("/api/notification/call/amd-callback/{call_log_id}/{cb_token}");
    let amd_url = format!("{public_base}/notification/call/amd-callback/{call_log_id}/{cb_token}");
    let mut amd_params = BTreeMap::new();
    amd_params.insert("AnsweredBy".to_owned(), vec!["machine_start".to_owned()]);
    let amd_sig = compute_twilio_signature(auth_token, &amd_url, &amd_params);
    let amd_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(&amd_path)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-twilio-signature", amd_sig)
            .body(Body::from("AnsweredBy=machine_start"))?,
    )
    .await?;
    assert_eq!(
        amd_resp.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Twilio AMD callback must propagate CallLog DB write failures as 500"
    );

    // Confirm row untouched (still at version 1).
    let row = sqlx::query(r#"SELECT "status", "version" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(row.get::<String, _>("status"), "Calling");
    assert_eq!(row.get::<i32, _>("version"), 1);
    Ok(())
}

async fn seed_on_call_timeline(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
) -> Result<Uuid, sqlx::Error> {
    let policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Primary', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{}", policy_id.simple()))
    .execute(pool)
    .await?;

    let exec_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
            "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Executing', 'Executing policy', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_log_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(pool)
    .await?;

    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
            "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'Executing', 'Started', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .execute(pool)
    .await?;

    let user_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
            "onCallDutyPolicyExecutionLogTimelineId", "userId", "status", "statusMessage",
            "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, 'Executing', 'Notifying user', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    let timeline_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
            "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "userId",
            "status", "statusMessage", "isAcknowledged", "userNotificationEventType",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, $6, $7, 'Calling', 'Calling user', false, 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(timeline_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .bind(user_log_id)
    .bind(user_id)
    .execute(pool)
    .await?;

    Ok(timeline_id)
}

#[tokio::test]
async fn twilio_dispatch_persists_sids_keeps_calling_status_builds_amd_url_and_dedupes_terminal_callbacks(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (project_id, user_id) = seed_project_and_user(&pool).await?;
    let timeline_id = seed_on_call_timeline(&pool, project_id, user_id).await?;

    let sms_twilio =
        FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM_16425_PERSISTED"}"#).await?;
    let call_twilio =
        FakeProvider::start(StatusCode::CREATED, r#"{"sid":"CA_16425_PERSISTED"}"#).await?;
    let auth_token = "twilio-auth-token-16425";
    let public_base = "https://oneuptime.example.com";

    // 1. SMS dispatch persists `SmsLog.providerMessageId`.
    let sms_app = router(
        NotificationRouterState {
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC16425",
                auth_token,
                "+15550001000",
                Some(sms_twilio.base_url.clone()),
            ))),
            twilio_webhook_auth_token: Some(auth_token.to_owned()),
            twilio_public_base_url: public_base.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let sms_resp = post_json(
        &sms_app,
        "/sms/send",
        &json!({
            "projectId": project_id.to_string(),
            "to": "+15551112222",
            "message": "Alert SMS 16425"
        }),
    )
    .await?;
    assert_eq!(sms_resp.status, StatusCode::OK, "sms: {}", sms_resp.text());
    let sms_row =
        sqlx::query(r#"SELECT "providerMessageId", "status" FROM "SmsLog" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        sms_row
            .get::<Option<String>, _>("providerMessageId")
            .as_deref(),
        Some("SM_16425_PERSISTED"),
        "Twilio MessageSid must be persisted on SmsLog.providerMessageId"
    );
    assert_eq!(sms_row.get::<String, _>("status"), "Sending");

    // 2. Call dispatch with `userOnCallLogTimelineId` persists `CallLog.providerCallId`,
    //    keeps initial status `"Calling"` while status callback URL is configured, and
    //    auto-builds `AsyncAmdStatusCallback` -> `/notification/call/amd-callback/{id}/{token}`.
    let call_app = router(
        NotificationRouterState {
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC16425",
                auth_token,
                "+15550001000",
                Some(call_twilio.base_url.clone()),
            ))),
            twilio_webhook_auth_token: Some(auth_token.to_owned()),
            twilio_public_base_url: public_base.to_owned(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let call_resp = post_json(
        &call_app,
        "/call/make-call",
        &json!({
            "projectId": project_id.to_string(),
            "userOnCallLogTimelineId": timeline_id.to_string(),
            "to": "+15551113333",
            "callRequest": {
                "data": [{ "type": "Say", "message": "Production incident alert" }]
            }
        }),
    )
    .await?;
    assert_eq!(
        call_resp.status,
        StatusCode::OK,
        "call: {}",
        call_resp.text()
    );

    let call_row = sqlx::query(
        r#"SELECT "_id", "providerCallId", "status", "statusCallbackToken", "version",
                  "callData"->>'voicemailMessage' AS "forVoicemail"
           FROM "CallLog"
           WHERE "projectId" = $1"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    let for_voicemail: Option<String> = call_row.get("forVoicemail");
    let expected = "Production incident alert. Open OneUptime to respond. Good bye.";
    assert_eq!(for_voicemail.as_deref(), Some(expected));
    let call_log_id: Uuid = call_row.get("_id");
    let cb_token: String = call_row
        .get::<Option<String>, _>("statusCallbackToken")
        .ok_or("missing statusCallbackToken")?;
    assert_eq!(
        call_row
            .get::<Option<String>, _>("providerCallId")
            .as_deref(),
        Some("CA_16425_PERSISTED"),
        "Twilio CallSid must be persisted on CallLog.providerCallId"
    );
    assert_eq!(
        call_row.get::<String, _>("status"),
        "Calling",
        "Twilio call with status callback URL must stay in Calling status until callback arrives"
    );

    let captured_call = call_twilio.single_request()?;
    assert_eq!(
        captured_call.form_value("AsyncAmd").as_deref(),
        Some("true")
    );
    let amd_cb = captured_call
        .form_value("AsyncAmdStatusCallback")
        .ok_or("expected auto-built AsyncAmdStatusCallback")?;
    assert!(
        amd_cb.contains(&format!(
            "{public_base}/notification/call/amd-callback/{call_log_id}/{cb_token}"
        )),
        "auto-built AMD callback URL mismatch: {amd_cb}"
    );

    // 3. First Twilio `completed` callback transitions `Calling` -> `Success`.
    let status_path = format!("/api/notification/call/status-callback/{call_log_id}/{cb_token}");
    let status_url =
        format!("{public_base}/notification/call/status-callback/{call_log_id}/{cb_token}");
    let mut completed_params = BTreeMap::new();
    completed_params.insert("CallStatus".to_owned(), vec!["completed".to_owned()]);
    let completed_sig = compute_twilio_signature(auth_token, &status_url, &completed_params);
    let cb_ok = send(
        &call_app,
        Request::builder()
            .method("POST")
            .uri(&status_path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-twilio-signature", completed_sig)
            .body(Body::from("CallStatus=completed"))?,
    )
    .await?;
    assert_eq!(cb_ok.status, StatusCode::OK);
    let after_complete = sqlx::query(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(after_complete.get::<String, _>("status"), "Success");

    // 4. A second status callback (`busy`) leaves how the call ended. That a machine answered it
    //    is reported on its own, and Twilio calls such a call completed too: it is written.
    let mut busy_params = BTreeMap::new();
    busy_params.insert("CallStatus".to_owned(), vec!["busy".to_owned()]);
    let busy_sig = compute_twilio_signature(auth_token, &status_url, &busy_params);
    let dup_cb = send(
        &call_app,
        Request::builder()
            .method("POST")
            .uri(&status_path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-twilio-signature", busy_sig)
            .body(Body::from("CallStatus=busy"))?,
    )
    .await?;
    assert_eq!(dup_cb.status, StatusCode::OK);
    let after_busy = sqlx::query(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(call_log_id)
        .fetch_one(&pool)
        .await?;
    assert_eq!(after_busy.get::<String, _>("status"), "Success");

    let amd_path = format!("/api/notification/call/amd-callback/{call_log_id}/{cb_token}");
    let amd_url = format!("{public_base}/notification/call/amd-callback/{call_log_id}/{cb_token}");
    let mut amd_params = BTreeMap::new();
    amd_params.insert("AnsweredBy".to_owned(), vec!["machine_start".to_owned()]);
    let amd_sig = compute_twilio_signature(auth_token, &amd_url, &amd_params);
    let late_amd = send(
        &call_app,
        Request::builder()
            .method("POST")
            .uri(&amd_path)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-twilio-signature", amd_sig)
            .body(Body::from("AnsweredBy=machine_start"))?,
    )
    .await?;
    assert_eq!(late_amd.status, StatusCode::OK);

    let final_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(call_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(final_status, "Voicemail");

    // 5. When `Project.detectVoicemailOnCalls = false`, AMD callback is NOT attached.
    sqlx::query(r#"UPDATE "Project" SET "detectVoicemailOnCalls" = false WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let no_amd_resp = post_json(
        &call_app,
        "/call/make-call",
        &json!({
            "projectId": project_id.to_string(),
            "userOnCallLogTimelineId": timeline_id.to_string(),
            "to": "+15551114444",
            "callRequest": {
                "data": [{ "type": "Say", "message": "No AMD expected" }]
            }
        }),
    )
    .await?;
    assert_eq!(no_amd_resp.status, StatusCode::OK);
    let reqs = call_twilio.requests();
    let second_call = reqs.get(1).ok_or("expected second call request")?;
    assert!(
        second_call.form_value("AsyncAmdStatusCallback").is_none(),
        "AMD callback must not be sent when Project.detectVoicemailOnCalls is false"
    );

    // 6. Without a public base URL (no status callback URL), Twilio call immediately marks `Success`.
    let no_cb_app = router(
        NotificationRouterState {
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC16425",
                auth_token,
                "+15550001000",
                Some(call_twilio.base_url.clone()),
            ))),
            twilio_public_base_url: String::new(),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let no_cb_resp = post_json(
        &no_cb_app,
        "/call/make-call",
        &json!({
            "projectId": project_id.to_string(),
            "to": "+15551115555",
            "callRequest": {
                "data": [{ "type": "Say", "message": "No callback host" }]
            }
        }),
    )
    .await?;
    assert_eq!(no_cb_resp.status, StatusCode::OK);
    let no_cb_status: String = sqlx::query_scalar(
        r#"SELECT "status" FROM "CallLog" WHERE "projectId" = $1 AND "toNumber" = '+15551115555'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(no_cb_status, "Success");

    // The same of an SMS, whose log has no token: nobody will show it.
    let no_cb_sms = post_json(
        &no_cb_app,
        "/sms/send",
        &json!({
            "projectId": project_id.to_string(),
            "to": "+15551115555",
            "message": "No callback host"
        }),
    )
    .await?;
    assert_eq!(no_cb_sms.status, StatusCode::OK);
    let no_cb_sms: (String, bool) = sqlx::query_as(
        r#"SELECT "status", "statusCallbackToken" IS NOT NULL FROM "SmsLog"
           WHERE "projectId" = $1 AND "toNumber" = '+15551115555'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(no_cb_sms, ("Sent".to_owned(), false));

    Ok(())
}

#[tokio::test]
async fn phone_number_release_and_alt_dtmf_callbacks_propagate_errors_instead_of_swallowing(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::parse_str(&auth.project_id)?;
    let owner_id = Uuid::parse_str(&auth.owner_user_id)?;

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'ErrProp', $2, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("errprop-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, true, NOW(), NOW())"#,
    )
    .bind(owner_id)
    .bind(format!("owner-{}@errprop.test", owner_id.simple()))
    .bind(format!("owner-{}", owner_id.simple()))
    .execute(&pool)
    .await?;

    let config_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let phone_row_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "projectId", "name", "slug", "providerType", "usedFor",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Unconfigured Twilio', $3, 'Twilio', 'Calls and SMS', NOW(), NOW(), 1)"#,
    )
    .bind(config_id)
    .bind(project_id)
    .bind(format!("cfg-{}", config_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy"
           ("_id", "projectId", "name", "slug", "projectCallSMSConfigId", "isEnabled",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Support Line', $3, $4, true, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("icp-{}", policy_id.simple()))
    .bind(config_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicyPhoneNumber"
           ("_id", "projectId", "incomingCallPolicyId", "projectCallSMSConfigId",
            "phoneNumber", "callProviderPhoneNumberId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, '+14155550199', 'PN_KEEP_16426', NOW(), NOW(), 1)"#,
    )
    .bind(phone_row_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(config_id)
    .execute(&pool)
    .await?;

    let owner_headers_owned = auth.owner_headers();
    let owner_headers: Vec<(&str, &str)> = owner_headers_owned
        .iter()
        .map(|(k, v)| (*k, v.as_str()))
        .collect();

    // 1. Releasing a policy phone number when Twilio config cannot be resolved MUST fail
    //    and MUST NOT delete the DB row (preventing orphaned billed Twilio numbers).
    let no_twilio_app = router(
        NotificationRouterState::default()
            .with_auth_resolver(Arc::clone(&auth.resolver) as _)
            .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let fail_resolve = delete_with_headers(
        &no_twilio_app,
        &format!("/phone-number/release/{policy_id}"),
        &owner_headers,
    )
    .await?;
    assert_eq!(
        fail_resolve.status,
        StatusCode::BAD_REQUEST,
        "missing Twilio credentials must fail phone release: {}",
        fail_resolve.text()
    );
    let still_present: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncomingCallPolicyPhoneNumber" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(phone_row_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        still_present, 1,
        "DB row must not be deleted when Twilio release config could not be resolved"
    );

    // 2. When Twilio release succeeds (using project-owned config) but the row cannot be deleted,
    //    the handler MUST return 500.
    let ok_twilio = FakeProvider::start(StatusCode::NO_CONTENT, "").await?;
    sqlx::query(
        r#"UPDATE "ProjectCallSMSConfig"
           SET "twilioAccountSID" = 'AC16426',
               "twilioAuthToken" = 'tok-16426',
               "twilioPrimaryPhoneNumber" = '+15550001000'
           WHERE "_id" = $1"#,
    )
    .bind(config_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION fail_r2_t7_10_update() RETURNS trigger AS $$
           BEGIN
               RAISE EXCEPTION 'simulated db write failure';
           END;
           $$ LANGUAGE plpgsql;"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER fail_icp_phone_delete BEFORE UPDATE OR DELETE ON "IncomingCallPolicyPhoneNumber"
           FOR EACH ROW EXECUTE FUNCTION fail_r2_t7_10_update();"#,
    )
    .execute(&pool)
    .await?;
    let db_fail_app = router(
        NotificationRouterState {
            twilio_api_base_url_override: Some(ok_twilio.base_url.clone()),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), pg_service(&pool), None),
    );
    let fail_delete = delete_with_headers(
        &db_fail_app,
        &format!("/phone-number/release/{policy_id}"),
        &owner_headers,
    )
    .await?;
    assert_eq!(
        fail_delete.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "DB delete failure after Twilio release must return 500: {}",
        fail_delete.text()
    );

    // 3. Azure ACS, Sinch PIE, and SIP Voice Gateway DTMF callbacks MUST return 500 when
    //    `apply_on_call_keypad_digit` hits a DB failure (instead of swallowing and returning 200).
    let timeline_id = seed_on_call_timeline(&pool, project_id, owner_id).await?;
    sqlx::query(
        r#"CREATE TRIGGER fail_timeline_keypad_update BEFORE UPDATE ON "UserOnCallLogTimeline"
           FOR EACH ROW EXECUTE FUNCTION fail_r2_t7_10_update();"#,
    )
    .execute(&pool)
    .await?;

    let azure_call_id = Uuid::new_v4();
    let sinch_call_id = Uuid::new_v4();
    let sip_call_id = Uuid::new_v4();
    for (cid, tok, prov, provider_call_id) in [
        (
            azure_call_id,
            "tok-az-16426",
            "AzureCommunicationServices",
            None,
        ),
        (
            sinch_call_id,
            "tok-si-16426",
            "Sinch",
            Some("sinch-call-16426"),
        ),
        (sip_call_id, "tok-sip-16426", "SipVoiceGateway", None),
    ] {
        sqlx::query(
            r#"INSERT INTO "CallLog"
               ("_id", "projectId", "toNumber", "fromNumber", "callData", "status",
                "statusCallbackToken", "userOnCallLogTimelineId", "providerType", "providerCallId",
                "createdAt", "updatedAt", "version")
               VALUES ($1, $2, '+14155550188', '+15551230000', '{}'::jsonb, 'Calling', $3, $4, $5, $6, NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(project_id)
        .bind(tok)
        .bind(timeline_id)
        .bind(prov)
        .bind(provider_call_id)
        .execute(&pool)
        .await?;
    }

    let sinch_key = "sinch-app-key-16426";
    let sinch_secret_b64 = BASE64_STANDARD.encode(b"sinch-secret-bytes-16426");
    let sip_secret = "sip-gateway-secret-16426";
    let mut cb_state =
        NotificationRouterState::default().with_pg_stores(pool.clone(), pg_service(&pool), None);
    cb_state
        .alt_callback_secrets
        .sinch_voice_apps
        .push(SinchVoiceAppSecret {
            application_key: sinch_key.to_owned(),
            application_secret: sinch_secret_b64.clone(),
            project_id: None,
        });
    cb_state
        .alt_callback_secrets
        .sip_gateway_secrets
        .push(sip_secret.to_owned());
    let cb_app = router(cb_state);

    // 3a. Azure ACS RecognizeCompleted -> 500
    let az_resp = send(
        &cb_app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/api/notification/call/azure-acs-events/{azure_call_id}/tok-az-16426"
            ))
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(
                json!([{
                    "type": "Microsoft.Communication.RecognizeCompleted",
                    "data": { "recognizeResult": { "dtmfResult": { "tones": ["one"] } } }
                }])
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(
        az_resp.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Azure ACS DTMF DB error must return 500: {}",
        az_resp.text()
    );

    // 3b. Sinch PIE -> 500
    let sinch_path = "/api/notification/call/sinch-voice-callback";
    let sinch_body = json!({
        "event": "pie",
        "callid": "sinch-call-16426",
        "menuResult": { "type": "return", "value": "1" }
    })
    .to_string();
    let sinch_ts = Utc::now().to_rfc3339();
    let sinch_ct = "application/json";
    let body_md5_b64 = BASE64_STANDARD.encode(Md5::digest(sinch_body.as_bytes()));
    let sinch_str_to_sign =
        format!("POST\n{body_md5_b64}\n{sinch_ct}\nx-timestamp:{sinch_ts}\n{sinch_path}");
    let sinch_secret_bytes = BASE64_STANDARD.decode(&sinch_secret_b64)?;
    let mut sinch_mac = Hmac::<Sha256>::new_from_slice(&sinch_secret_bytes)?;
    sinch_mac.update(sinch_str_to_sign.as_bytes());
    let sinch_sig = BASE64_STANDARD.encode(sinch_mac.finalize().into_bytes());
    let sinch_resp = send(
        &cb_app,
        Request::builder()
            .method("POST")
            .uri(sinch_path)
            .header(header::CONTENT_TYPE, sinch_ct)
            .header("x-timestamp", &sinch_ts)
            .header(
                header::AUTHORIZATION,
                format!("Application {sinch_key}:{sinch_sig}"),
            )
            .body(Body::from(sinch_body))?,
    )
    .await?;
    assert_eq!(
        sinch_resp.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "Sinch PIE DTMF DB error must return 500: {}",
        sinch_resp.text()
    );

    // 3c. SIP Voice Gateway DTMF -> 500
    let sip_body = json!({
        "status": "answered",
        "dtmfDigit": "1"
    })
    .to_string();
    let mut sip_mac = Hmac::<Sha256>::new_from_slice(sip_secret.as_bytes())?;
    sip_mac.update(sip_body.as_bytes());
    let sip_sig = format!("sha256={}", hex::encode(sip_mac.finalize().into_bytes()));
    let sip_resp = send(
        &cb_app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/api/notification/call/sip-status-callback/{sip_call_id}/tok-sip-16426"
            ))
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-oneuptime-signature", sip_sig)
            .body(Body::from(sip_body))?,
    )
    .await?;
    assert_eq!(
        sip_resp.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "SIP Voice Gateway DTMF DB error must return 500: {}",
        sip_resp.text()
    );

    Ok(())
}
