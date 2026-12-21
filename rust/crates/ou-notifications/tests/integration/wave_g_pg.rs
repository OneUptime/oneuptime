//! Wave G behavioral unit + live-Postgres + mock-HTTP integration tests closing remaining
//! production coverage gaps across `ou-notifications` and consolidating mock-`NotificationDataStore`
//! tests cleanly inside `tests/integration/`.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_base_api::{
    AuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan, ResolvedApiKey,
    SsoCheckStatus, UserSessionClaims,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_crypto::hmac_sha256_hex;
use ou_db_pg::props::PlanType;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceType};
use ou_db_pg::{DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::DashboardUrl;
use ou_notifications::chat_members::{member_props, ChatRefusal};
use ou_notifications::custom_channel::{
    send_custom_channel, CustomChannelConfig, CustomChannelFailure, MqttChannelConfig,
};
use ou_notifications::delivery_reports::count_whatsapp_report;
use ou_notifications::email_store::{EmailStore, PgEmailStore};
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient, WhatsAppDeliveryStatus};
use ou_notifications::router::incoming_call::{
    generate_greeting_and_dial_twiml, generate_hangup_twiml,
};
use ou_notifications::router::stores::{
    AttachPolicyPhoneNumber, CallLogCallbackRecord, ClaimedTelegramRow, EmailDeliveryEventKind,
    GlobalTelegramConfig, GlobalWhatsAppConfig, NewCallLog, NewMessageLog, NewSmsLog,
    NewWorkspaceLog, NotificationDataStore, PolicyPhoneNumberRow, PolicyPhoneOwnerRecord,
    PreviewIncidentRecord, PreviewStatusPagesResult, ProjectCallSmsConfigRecord,
    SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord,
};
use ou_notifications::router::{EmailEventSecrets, NotificationRouterState};
use ou_notifications::sending_health::{
    ProjectSenderType, ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel,
    ServerSendingOutcome,
};
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient};
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::telegram_polling::{
    run_telegram_polling, TelegramPollOutcome, POLL_LOCK_NAMESPACE, POLL_LOCK_TIMEOUT,
    TELEGRAM_POLL_JOB_NAME,
};
use ou_notifications::telegram_updates::TelegramVerificationOutcome;
use ou_notifications::telephony_config::{ServerGatewayConfig, ServerTelephonyConfig};
use ou_notifications::voice_sms::{compute_twilio_signature, TwilioClient, TwimlStep};
use ou_notifications::whatsapp_store::WhatsAppStatusMoved;
use ou_notifications::workspace_app_health::{
    workspace_app_statuses, MicrosoftTeamsAppSettings, SlackAppSettings, WorkspaceApp,
    WorkspaceAppProblem, WorkspaceAppState,
};
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_channel_links::matrix_channel_url;
use ou_notifications::workspace_channel_members::{ChannelMembers, ChannelRecord, StoredChannel};
use ou_notifications::workspace_connection::ProjectAuth;
use ou_notifications::workspace_refusal::describe_matrix_refusal;
use ou_notifications::workspace_user_groups::{
    groups_following_schedules, request_sync_for_groups, request_sync_for_schedules,
    GroupWorkspace, Person, Problem, Target, TeamsAppCredentials, UserGroupError,
    WorkspaceUserGroupManager, WorkspaceUserGroupSync,
};
use ou_security::{
    InMemoryRateLimitStore, VerificationCodeRateLimit, VerificationCodeRateLimitConfig,
};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::router_support::{router, send, TestResult};

const TWILIO_SID: &str = concat!("AC", "99000000000000000000000000000001");
const META_TOKEN: &str = concat!("EAA", "ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789abcdef");

#[tokio::test]
async fn pure_helpers_links_refusals_health_delivery_twiml_and_speech_fallback() -> TestResult {
    // 1. workspace_channel_links::matrix_channel_url with web client, matrix.to permalink, & invalid room ID
    assert_eq!(
        matrix_channel_url(
            "!room1:matrix.example.org",
            Some("https://matrix.example.org:8448"),
            Some("https://element.example.org/app/")
        )
        .as_deref(),
        Some("https://element.example.org/app/#/room/!room1%3Amatrix.example.org")
    );
    assert_eq!(
        matrix_channel_url("!room1:matrix.example.org:8448", None, None).as_deref(),
        Some(
            "https://matrix.to/#/!room1%3Amatrix.example.org%3A8448?via=matrix.example.org%3A8448"
        )
    );
    assert_eq!(
        matrix_channel_url("!bare-room-id", Some("https://matrix.example.org"), None),
        None
    );

    // 2. slack::markdown_to_slack_mrkdwn __bold__ & ~~strike~~
    assert_eq!(
        markdown_to_slack_mrkdwn("Check __important__ and ~~old~~"),
        "Check *important* and ~old~"
    );

    // 3. workspace_refusal::describe_matrix_refusal unknown errcode with & without message
    let with_msg = describe_matrix_refusal(Some(418), "M_CUSTOM_TEAPOT", "Short and stout");
    assert!(with_msg.contains("Short and stout"), "{with_msg}");
    let no_msg = describe_matrix_refusal(Some(418), "M_CUSTOM_TEAPOT", "   ");
    assert!(no_msg.contains("M_CUSTOM_TEAPOT"), "{no_msg}");

    // 4. workspace_app_health: title, as_str, state as_str, workspace_app_statuses
    assert_eq!(WorkspaceApp::Slack.title(), "Slack");
    assert_eq!(WorkspaceApp::MicrosoftTeams.title(), "Microsoft Teams");
    assert_eq!(WorkspaceApp::Slack.as_str(), "slack");
    assert_eq!(WorkspaceApp::MicrosoftTeams.as_str(), "microsoft-teams");
    assert_eq!(WorkspaceAppState::NotSetUp.as_str(), "not-set-up");
    assert_eq!(WorkspaceAppState::Untested.as_str(), "untested");
    assert_eq!(WorkspaceAppState::Working.as_str(), "working");
    assert_eq!(
        WorkspaceAppProblem::BotCloudMismatch.as_str(),
        "bot-cloud-mismatch"
    );
    let statuses = workspace_app_statuses(
        &SlackAppSettings::from_lookup(|_| None),
        &MicrosoftTeamsAppSettings::from_lookup(|_| None),
        None,
        None,
    );
    assert_eq!(statuses.len(), 2);

    // 5. delivery_reports::count_whatsapp_report with numeric, string, and null Meta error codes
    let moved = WhatsAppStatusMoved {
        from: None,
        project_id: Some(Uuid::new_v4()),
        is_on_call_page: true,
        created_at: Some(Utc::now()),
    };
    count_whatsapp_report(
        &moved,
        WhatsAppDeliveryStatus::Failed,
        &json!({"errors": [{"code": 131026}]}),
    );
    count_whatsapp_report(
        &moved,
        WhatsAppDeliveryStatus::Failed,
        &json!({"errors": [{"code": "131047"}]}),
    );
    count_whatsapp_report(
        &moved,
        WhatsAppDeliveryStatus::Failed,
        &json!({"errors": [{"code": null}]}),
    );

    // 6. incoming_call XML attr escaping (&, <, ", \t, \n, \r)
    let dial = generate_greeting_and_dial_twiml(
        "Hello & <welcome>",
        "+15550001111",
        "+15550002222",
        15,
        "https://app.test/cb?a=1&b=<2>\"3\"\t\n\r",
        Some("fr"),
    );
    assert!(dial.contains("&amp;"));
    assert!(dial.contains("&lt;"));
    assert!(dial.contains("&quot;"));
    assert!(dial.contains("&#x9;"));
    assert!(dial.contains("&#xA;"));
    assert!(dial.contains("&#xD;"));
    let _hangup = generate_hangup_twiml(Some("Bye"), Some("es"));

    // 7. Debug redaction impls on ProjectAuth & WorkspaceUserGroupError & Target
    let auth = ProjectAuth {
        id: Some(Uuid::new_v4()),
        auth_token: "super-secret-token".to_owned(),
        auth_token_expires_at: None,
        workspace_project_id: "T1".to_owned(),
        misc_data: json!({}),
        is_broken: false,
    };
    let adbg = format!("{auth:?}");
    assert!(adbg.contains("ProjectAuth"));
    assert!(!adbg.contains("super-secret-token"));
    let gerr = UserGroupError::with_detail(Problem::Refused, "nope");
    assert!(format!("{gerr:?}").contains("nope"));
    let target = Target {
        project_id: Uuid::new_v4().to_string(),
        auth_token: "secret-group-token".to_owned(),
        workspace_project_id: "T1".to_owned(),
        workspace_group_id: "S1".to_owned(),
        workspace_team_id: None,
        name: "On-Call".to_owned(),
    };
    let tdbg = format!("{target:?}");
    assert!(tdbg.contains("On-Call"));
    assert!(!tdbg.contains("secret-group-token"));
    let _p = Person {
        user_id: Uuid::new_v4().to_string(),
        email: "a@b.test".to_owned(),
        connected_workspace_user_id: None,
    };

    // 8. TwilioClient::make_call speech fallback when Twilio returns 400 voice error 13520 on 1st attempt!
    let attempts = Arc::new(AtomicUsize::new(0));
    let mock_tw = Router::new().route(
        "/2010-04-01/Accounts/{sid}/Calls.json",
        post({
            let attempts = Arc::clone(&attempts);
            move || {
                let attempts = Arc::clone(&attempts);
                async move {
                    if attempts.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(json!({"code": 13520, "message": "Say invalid voice"})),
                        )
                    } else {
                        (
                            StatusCode::CREATED,
                            Json(json!({"sid": "CA_FALLBACK_OK", "status": "queued"})),
                        )
                    }
                }
            }
        }),
    );
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", l.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(l, mock_tw).await;
    });
    let tw = TwilioClient::new(TWILIO_SID, "tok", "+15550001111", Some(base));
    let sid = tw
        .make_call(
            "+15550002222",
            &[TwimlStep::Say {
                message: "Alert".to_owned(),
            }],
            "fr-FR",
            Some("Polly.Lea-Neural"),
            None,
            None,
        )
        .await?;
    assert_eq!(sid, "CA_FALLBACK_OK");
    assert!(attempts.load(Ordering::SeqCst) >= 2);
    srv.abort();

    // 9. whatsapp_setup::WhatsAppClient connection refused (failure_words ECONNREFUSED)
    let dead = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead.local_addr()?.port();
    drop(dead);
    let wa_client = WhatsAppClient::new(format!("http://127.0.0.1:{dead_port}"));
    let wa_err = wa_client
        .verify_credentials(META_TOKEN, "123456789012345")
        .await;
    assert!(wa_err.is_err());

    Ok(())
}

/// Minimal `AuthResolver` stub for testing `chat_members::member_props` plan resolution branches.
#[derive(Debug)]
struct StubPlanAuth {
    mode: AtomicUsize, // 0 = Some(plan), 1 = None, 2 = Err
}

#[async_trait]
impl AuthResolver for StubPlanAuth {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        false
    }
    async fn verify_mcp_delegation(&self, _: &str) -> Result<McpDelegationClaims, DbError> {
        Err(DbError::NotAuthenticated("unused".to_owned()))
    }
    async fn resolve_user_session(&self, _: &str) -> Result<UserSessionClaims, DbError> {
        Err(DbError::NotAuthenticated("unused".to_owned()))
    }
    async fn resolve_api_key(&self, _: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        Ok(None)
    }
    async fn is_user_blocked(&self, _: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn get_project(&self, _: &str) -> Result<Option<ProjectAuthState>, DbError> {
        Ok(None)
    }
    async fn check_project_sso(
        &self,
        _: &str,
        _: &str,
        _: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        Ok(SsoCheckStatus::Satisfied)
    }
    async fn get_user_global_permissions(
        &self,
        _: &str,
    ) -> Result<ou_db_pg::UserGlobalAccessPermission, DbError> {
        Err(DbError::NotAuthenticated("unused".to_owned()))
    }
    async fn get_user_tenant_permissions(
        &self,
        _: &str,
        _: &str,
    ) -> Result<Option<ou_db_pg::UserTenantAccessPermission>, DbError> {
        Ok(None)
    }
    async fn get_user_team_ids(&self, _: &str, _: &str) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }
    async fn get_current_plan(&self, _: &str) -> Result<Option<ProjectPlan>, DbError> {
        match self.mode.load(Ordering::SeqCst) {
            0 => Ok(Some(ProjectPlan {
                plan: PlanType::Scale,
                is_subscription_unpaid: false,
            })),
            1 => Ok(None),
            _ => Err(DbError::Database("plan db down".to_owned())),
        }
    }
    async fn is_enterprise_edition(&self) -> bool {
        true
    }
}

#[tokio::test]
async fn live_pg_branding_chat_members_matrix_room_name_mattermost_not_in_team_and_record_channels(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let secret = "wave-g-enc-secret";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));

    // 1. email_store::PgEmailStore::load_branding with valid & invalid brandingLogo
    let email_store = PgEmailStore::new(Arc::clone(&service));
    for (logo, expect_some) in [
        ("https://cdn.example.test/logo.png", true),
        ("data:image/png;base64,AAAA", true),
        ("javascript:alert(1)", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "brandingProductName", "brandingWebsiteUrl", "brandingLogo", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Acme', 'https://acme.test', $2, NOW(), NOW(), 1)
               ON CONFLICT ("_id") DO UPDATE SET "brandingLogo" = EXCLUDED."brandingLogo""#,
        )
        .bind(Uuid::nil())
        .bind(logo)
        .execute(&pool)
        .await?;
        let branding = email_store.saved_email_branding().await?;
        assert_eq!(
            branding.and_then(|(b, _)| b.email_logo_url).is_some(),
            expect_some,
            "logo={logo}"
        );
    }

    // 2. chat_members::member_props with AuthResolver (Some(plan), None, Err -> PLAN_UNKNOWN_MESSAGE)
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'WG Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("wg-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'WG User', 'wg@example.test', $2, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("wgu-{}", user_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("wgt-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .execute(&pool)
    .await?;

    let stub_auth = StubPlanAuth {
        mode: AtomicUsize::new(0),
    };
    let props_plan = member_props(&pool, Some(&stub_auth), project_id, user_id)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert_eq!(props_plan.current_plan, Some(PlanType::Scale));
    assert!(props_plan.is_enterprise_edition);

    stub_auth.mode.store(1, Ordering::SeqCst);
    let props_none = member_props(&pool, Some(&stub_auth), project_id, user_id)
        .await
        .map_err(|e| format!("{e:?}"))?;
    assert!(props_none.current_plan.is_none());

    stub_auth.mode.store(2, Ordering::SeqCst);
    assert!(matches!(
        member_props(&pool, Some(&stub_auth), project_id, user_id).await,
        Err(ChatRefusal::Said(_))
    ));

    // 3. Mock Matrix + Mattermost server for:
    //    - matrix_room_name (m.room.name 404 -> m.room.canonical_alias "#ops:matrix.test" AND both 404 -> None)
    //    - Mattermost bot not in default team (403 on channel lookup + /users/me/teams excludes default team!)
    let mx_mode = Arc::new(AtomicUsize::new(0));
    let mock_ws = Router::new()
        .route(
            "/_matrix/client/v3/rooms/{room}/joined_members",
            get(|| async {
                Json(json!({
                    "joined": {
                        "@bot:matrix.test": {"display_name": "Bot"},
                        "@wg:matrix.test": {"display_name": "WG"}
                    }
                }))
            }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room}/state/m.room.name",
            get(|| async { (StatusCode::NOT_FOUND, Json(json!({"errcode": "M_NOT_FOUND"}))) }),
        )
        .route(
            "/_matrix/client/v3/rooms/{room}/state/m.room.canonical_alias",
            get({
                let mx_mode = Arc::clone(&mx_mode);
                move || {
                    let mx_mode = Arc::clone(&mx_mode);
                    async move {
                        if mx_mode.load(Ordering::SeqCst) == 0 {
                            (
                                StatusCode::OK,
                                Json(json!({"alias": "#ops-alias:matrix.test"})),
                            )
                        } else {
                            (
                                StatusCode::NOT_FOUND,
                                Json(json!({"errcode": "M_NOT_FOUND"})),
                            )
                        }
                    }
                }
            }),
        )
        .route(
            "/api/v4/teams/{tid}/channels",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({"id": "api.context.permissions.app_error", "message": "not in team"})),
                )
            }),
        )
        .route(
            "/api/v4/teams/{tid}/channels/name/{name}",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({"id": "api.context.permissions.app_error", "message": "not in team"})),
                )
            }),
        )
        .route(
            "/api/v4/users/me/teams",
            get(|| async { Json(json!([{"id": "other-team-26chars00000000", "name": "other"}])) }),
        );
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", l.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(l, mock_ws).await;
    });

    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let mm_team_id = "mmteam12345678901234567890";
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES
             ($1, $2, 'Matrix', 'matrix.test', $3, $4, NOW(), NOW(), 1),
             ($5, $2, 'Mattermost', $6, $7, $8, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ou_crypto::encrypt("mx-tok", secret))
    .bind(json!({"homeserverUrl": base, "botUserId": "@bot:matrix.test"}))
    .bind(Uuid::new_v4())
    .bind(mm_team_id)
    .bind(ou_crypto::encrypt("mm-tok", secret))
    .bind(json!({"serverUrl": base, "teamId": mm_team_id, "botUserId": "mmbot012345678901234567890"}))
    .execute(&pool)
    .await?;

    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service)).with_ssrf_policy(ssrf);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let cm = ChannelMembers::new(
        posts.clone(),
        pool.clone(),
        cache,
        DashboardUrl::new(true, "app.test"),
    );
    let rec = ChannelRecord {
        kind: WorkspaceEventType::Incident,
        id: Uuid::new_v4(),
        project_id,
    };
    let stored_no_name = vec![StoredChannel {
        id: "!room1:matrix.test".to_owned(),
        name: String::new(),
        workspace_type: WorkspaceType::Matrix,
        team_id: None,
    }];
    mx_mode.store(0, Ordering::SeqCst);
    let read_alias = cm.read(&rec, &stored_no_name, Some(user_id)).await?;
    assert_eq!(read_alias.len(), 1);
    assert_eq!(read_alias[0].name, "#ops-alias:matrix.test");

    mx_mode.store(1, Ordering::SeqCst);
    let read_fallback = cm.read(&rec, &stored_no_name, Some(user_id)).await?;
    assert_eq!(read_fallback.len(), 1);

    // Mattermost bot not in default team & named team (hits mattermost_matrix.rs L469-L488!)
    let blocks = vec![PostBlock::Markdown("Alert".to_owned())];
    let cnames = vec!["ops".to_owned()];
    let mut mm_post_default = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_post_default.channel_names = &cnames;
    let r_def = posts.post(project_id, &mm_post_default).await;
    assert!(r_def
        .errors
        .first()
        .is_some_and(|e| e.error.contains("default Mattermost team")));

    let mut mm_post_named = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_post_named.channel_names = &cnames;
    mm_post_named.team_id = Some(mm_team_id);
    let r_named = posts.post(project_id, &mm_post_named).await;
    assert!(r_named
        .errors
        .first()
        .is_some_and(|e| e.error.contains("Mattermost team chosen")));

    srv.abort();
    Ok(())
}

// ============================================================================
// Consolidated mock NotificationDataStore tests (migrated cleanly from src/)
// ============================================================================

#[derive(Debug)]
struct MinimalNotificationStore;

#[async_trait]
impl NotificationDataStore for MinimalNotificationStore {
    async fn find_call_sms_config(
        &self,
        _: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        Ok(None)
    }
    async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }
    async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
        Ok("sms-1".to_owned())
    }
    async fn find_sms_log_for_callback(
        &self,
        _: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        Ok(None)
    }
    async fn update_sms_log_status(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<(), DbError> {
        Ok(())
    }
    async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
        Ok("call-1".to_owned())
    }
    async fn find_call_log_for_callback(
        &self,
        _: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        Ok(None)
    }
    async fn update_call_log_status(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<(), DbError> {
        Ok(())
    }
    async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
        Ok("ws-1".to_owned())
    }
    async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
        Ok(None)
    }
    async fn list_user_push_devices(&self, _: &str) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        Ok(Vec::new())
    }
    async fn find_incoming_call_policy(
        &self,
        _: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
        Ok(None)
    }
    async fn is_phone_number_attached(&self, _: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn attach_policy_phone_number(
        &self,
        _: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError> {
        Ok("row-1".to_owned())
    }
    async fn list_policy_phone_numbers(
        &self,
        _: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
        Ok(Vec::new())
    }
    async fn delete_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }
    async fn clear_legacy_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }
    async fn find_preview_incident(
        &self,
        _: &str,
        _: &str,
        _: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        Ok(None)
    }
    async fn list_preview_status_pages(
        &self,
        _: &str,
        _: &[String],
        _: &[String],
        _: &str,
        _: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        Ok(PreviewStatusPagesResult::default())
    }
}

#[tokio::test]
async fn notification_data_store_trait_default_methods_behave_safely() -> TestResult {
    let wa_cfg = GlobalWhatsAppConfig {
        access_token: Some("secret-access-token".to_owned()),
        phone_number_id: Some("100200300".to_owned()),
        business_account_id: Some("999888777".to_owned()),
        app_secret: Some("super-secret".to_owned()),
        webhook_verify_token: Some("verify-secret".to_owned()),
    };
    let store = MinimalNotificationStore;
    let props = InteractionProps::default();
    store.check_call_sms_config_plan(&props).await?;
    assert!(store
        .call_sms_config_to_test("cfg", &props)
        .await?
        .is_none());
    assert!(!store.project_channel_is_on("proj", false).await?);

    let msg_log = NewMessageLog {
        to: "+15551234567".to_owned(),
        message_text: "hi".to_owned(),
        status: "Sent".to_owned(),
        ..NewMessageLog::default()
    };
    assert!(store.create_telegram_log(&msg_log).await?.is_none());
    assert!(store.create_whatsapp_log(&msg_log).await?.is_none());
    assert!(
        store
            .move_sms_log_status("sms-1", Some("Sending"), "Sent", None, None)
            .await?
    );
    assert!(store.find_server_telegram_bot_token().await?.is_none());
    assert!(store.find_server_whatsapp_credentials().await?.is_none());
    assert!(store
        .find_workspace_auth_token("proj", "Slack")
        .await?
        .is_none());
    assert!(store
        .list_call_sms_configs_by_provider(Some("proj"), "Telnyx")
        .await?
        .is_empty());
    assert!(store
        .find_sms_log_by_provider_message_id("ext-1")
        .await?
        .is_none());
    assert!(store
        .find_call_log_by_provider_call_id("call-1")
        .await?
        .is_none());
    assert!(store.find_call_log_call_data("call-1").await?.is_none());
    store
        .set_sms_log_provider_message_id("sms-1", "ext-1")
        .await?;
    store
        .set_call_log_provider_call_id("call-1", "ext-2")
        .await?;
    store.set_sms_log_cost("sms-1", 10).await?;
    store.set_call_log_cost("call-1", 25).await?;
    assert!(store
        .load_server_telephony_config()
        .await?
        .twilio_credentials(false)
        .is_none());
    assert!(store
        .load_global_telegram_config()
        .await?
        .bot_token
        .is_none());
    store
        .save_global_telegram_config(Some("tok"), Some("bot"), Some("sec"), Some(true))
        .await?;
    assert!(store
        .load_global_whatsapp_config()
        .await?
        .access_token
        .is_none());
    assert!(store.save_global_whatsapp_config(&wa_cfg).await.is_err());
    assert!(store
        .load_global_email_event_secrets()
        .await?
        .sns_allowed_topic_arns
        .is_empty());
    assert!(matches!(
        store
            .claim_telegram_verification_code("code", "123", 15)
            .await?,
        TelegramVerificationOutcome::Invalid
    ));
    assert!(!store.has_active_project_membership("p", "u").await?);
    let claimed = ClaimedTelegramRow {
        id: "r1".to_owned(),
        project_id: "p".to_owned(),
        user_id: "u".to_owned(),
    };
    assert_eq!(
        store
            .add_default_telegram_notification_rules(&claimed)
            .await?,
        0
    );
    assert!(
        !store
            .record_on_call_timeline_provider_report("tl-1", "Delivered", "ok")
            .await?
    );
    assert!(!store.is_on_call_timeline_acknowledged("tl-1").await?);
    assert!(!store.apply_on_call_keypad_digit("tl-1", "1").await?);
    assert_eq!(
        store
            .record_email_delivery_event(
                "sendgrid",
                EmailDeliveryEventKind::Delivered,
                &["m1".to_owned()],
                Some("a@example.com"),
                None,
                None,
            )
            .await?,
        0
    );
    store
        .record_server_sending_health(&ServerSendingOutcome::success(ServerSendingChannel::Sms))
        .await?;
    store
        .record_project_call_sms_sending_health(
            "p",
            "c",
            &ProjectSendingOutcome {
                project_id: Uuid::new_v4(),
                sender_type: ProjectSenderType::CallSmsConfig,
                sender_id: Uuid::new_v4(),
                part: ProjectSendingPart::Sms,
                succeeded: true,
                failure_reason: None,
                error_code: None,
                at: Utc::now(),
            },
        )
        .await?;
    assert_eq!(store.deactivate_push_device("tok").await?, 0);
    assert!(store.load_or_create_vapid_keys().await?.is_none());
    assert!(store.pg_pool().is_none());
    assert!(store.pg_service().is_none());
    Ok(())
}

#[derive(Debug)]
struct FaultyCallbackStore {
    fail_log_writes: bool,
    fail_aux_writes: bool,
}

#[async_trait]
impl NotificationDataStore for FaultyCallbackStore {
    async fn find_call_sms_config(
        &self,
        _: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        Ok(None)
    }
    async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
        Ok(vec!["proj-tw-tok".to_owned()])
    }
    async fn list_call_sms_configs_by_provider(
        &self,
        _: Option<&str>,
        _: &str,
    ) -> Result<Vec<ProjectCallSmsConfigRecord>, DbError> {
        Ok(vec![ProjectCallSmsConfigRecord {
            id: "c1".to_owned(),
            project_id: "p1".to_owned(),
            provider_type: Some("Gateway".to_owned()),
            twilio_account_sid: None,
            twilio_auth_token: None,
            twilio_primary_phone_number: None,
            twilio_call_voice: None,
            provider_config: None,
            provider_secrets: Some(
                json!({ "gatewaySecret": "gw-proj-sec", "sharedSecret": "gw-shared-sec" })
                    .to_string(),
            ),
        }])
    }
    async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
        Ok("sms-1".to_owned())
    }
    async fn find_sms_log_for_callback(
        &self,
        id: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        Ok(Some(SmsLogCallbackRecord {
            id: id.to_owned(),
            project_id: Some("p1".to_owned()),
            status: Some("Sent".to_owned()),
            status_callback_token: Some("cb-tok-1".to_owned()),
            user_on_call_log_timeline_id: Some("tl-1".to_owned()),
            created_at: None,
        }))
    }
    async fn update_sms_log_status(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<(), DbError> {
        if self.fail_log_writes {
            Err(DbError::Database("sms write err".to_owned()))
        } else {
            Ok(())
        }
    }
    async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
        Ok("call-1".to_owned())
    }
    async fn find_call_log_for_callback(
        &self,
        id: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        Ok(Some(CallLogCallbackRecord {
            id: id.to_owned(),
            project_id: Some("p1".to_owned()),
            status: Some("Calling".to_owned()),
            status_callback_token: Some("cb-tok-1".to_owned()),
            user_on_call_log_timeline_id: Some("tl-1".to_owned()),
            created_at: None,
        }))
    }
    async fn update_call_log_status(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<(), DbError> {
        if self.fail_log_writes {
            Err(DbError::Database("call write err".to_owned()))
        } else {
            Ok(())
        }
    }
    async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
        Ok("w1".to_owned())
    }
    async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
        Ok(None)
    }
    async fn list_user_push_devices(&self, _: &str) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        Ok(Vec::new())
    }
    async fn find_incoming_call_policy(
        &self,
        _: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
        Ok(None)
    }
    async fn is_phone_number_attached(&self, _: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn attach_policy_phone_number(
        &self,
        _: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError> {
        Ok("r1".to_owned())
    }
    async fn list_policy_phone_numbers(
        &self,
        _: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
        Ok(Vec::new())
    }
    async fn delete_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }
    async fn clear_legacy_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }
    async fn find_preview_incident(
        &self,
        _: &str,
        _: &str,
        _: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        Ok(None)
    }
    async fn list_preview_status_pages(
        &self,
        _: &str,
        _: &[String],
        _: &[String],
        _: &str,
        _: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        Ok(PreviewStatusPagesResult::default())
    }
    async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
        Ok(ServerTelephonyConfig {
            gateway: Some(ServerGatewayConfig {
                url: "http://127.0.0.1:9".to_owned(),
                secret: "gw-srv-sec".to_owned(),
            }),
            ..ServerTelephonyConfig::default()
        })
    }
    async fn record_on_call_timeline_provider_report(
        &self,
        _: &str,
        _: &str,
        _: &str,
    ) -> Result<bool, DbError> {
        if self.fail_aux_writes {
            Err(DbError::Database("timeline err".to_owned()))
        } else {
            Ok(true)
        }
    }
    async fn is_on_call_timeline_acknowledged(&self, _: &str) -> Result<bool, DbError> {
        if self.fail_aux_writes {
            Err(DbError::Database("ack check err".to_owned()))
        } else {
            Ok(false)
        }
    }
    async fn record_server_sending_health(&self, _: &ServerSendingOutcome) -> Result<(), DbError> {
        if self.fail_aux_writes {
            Err(DbError::Database("health err".to_owned()))
        } else {
            Ok(())
        }
    }
}

#[tokio::test]
async fn callback_gateway_handlers_faulty_store_error_and_health_paths() -> TestResult {
    for (fail_log_writes, fail_aux_writes) in [(true, true), (false, true), (false, false)] {
        let app = router(NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.test".to_owned(),
            data_store: Some(Arc::new(FaultyCallbackStore {
                fail_log_writes,
                fail_aux_writes,
            })),
            ..NotificationRouterState::default()
        });
        let expected_status = if fail_log_writes {
            StatusCode::INTERNAL_SERVER_ERROR
        } else {
            StatusCode::OK
        };

        // Signed Twilio SMS callback ("failed")
        let sms_url = "https://oneuptime.test/sms/status-callback/sms-1/cb-tok-1";
        let sms_params = BTreeMap::from([
            ("MessageStatus".to_owned(), vec!["failed".to_owned()]),
            ("ErrorCode".to_owned(), vec!["30003".to_owned()]),
            ("ErrorMessage".to_owned(), vec!["Unreachable".to_owned()]),
        ]);
        let sms_sig = compute_twilio_signature("proj-tw-tok", sms_url, &sms_params);
        let r_sms = send(
            &app,
            Request::builder()
                .method("POST")
                .uri("/sms/status-callback/sms-1/cb-tok-1")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-twilio-signature", sms_sig)
                .body(Body::from(
                    "MessageStatus=failed&ErrorCode=30003&ErrorMessage=Unreachable",
                ))?,
        )
        .await?;
        assert_eq!(r_sms.status, expected_status);

        // Signed Twilio Call callback ("failed")
        let call_url = "https://oneuptime.test/call/status-callback/call-1/cb-tok-1";
        let call_params = BTreeMap::from([
            ("CallStatus".to_owned(), vec!["failed".to_owned()]),
            ("ErrorCode".to_owned(), vec!["31000".to_owned()]),
        ]);
        let call_sig = compute_twilio_signature("proj-tw-tok", call_url, &call_params);
        let r_call = send(
            &app,
            Request::builder()
                .method("POST")
                .uri("/call/status-callback/call-1/cb-tok-1")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-twilio-signature", call_sig)
                .body(Body::from("CallStatus=failed&ErrorCode=31000"))?,
        )
        .await?;
        assert_eq!(r_call.status, expected_status);

        // Signed Twilio AMD callback ("machine_start")
        let amd_url = "https://oneuptime.test/call/amd-callback/call-1/cb-tok-1";
        let amd_params =
            BTreeMap::from([("AnsweredBy".to_owned(), vec!["machine_start".to_owned()])]);
        let amd_sig = compute_twilio_signature("proj-tw-tok", amd_url, &amd_params);
        let r_amd = send(
            &app,
            Request::builder()
                .method("POST")
                .uri("/call/amd-callback/call-1/cb-tok-1")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-twilio-signature", amd_sig)
                .body(Body::from("AnsweredBy=machine_start"))?,
        )
        .await?;
        assert_eq!(r_amd.status, expected_status);

        // Gateway delivery callbacks for SMS (delivered & failed) and Call (completed & failed)
        for (kind, status_str) in [
            ("sms", "delivered"),
            ("sms", "failed"),
            ("call", "completed"),
            ("call", "failed"),
        ] {
            let body_bytes = serde_json::to_vec(&json!({
                "status": status_str,
                "errorCode": "E1",
                "errorMessage": "carrier note"
            }))?;
            let sig = format!("sha256={}", hmac_sha256_hex(b"gw-proj-sec", &body_bytes));
            let r_gw = send(
                &app,
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/call-and-sms-gateway/status-callback/{kind}/log-1/cb-tok-1"
                    ))
                    .header("content-type", "application/json")
                    .header("x-oneuptime-signature", sig)
                    .body(Body::from(body_bytes))?,
            )
            .await?;
            assert_eq!(r_gw.status, expected_status);
        }
    }
    Ok(())
}

#[derive(Debug)]
struct PollingTestStore;

#[async_trait]
impl NotificationDataStore for PollingTestStore {
    async fn find_call_sms_config(
        &self,
        _: &str,
    ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
        Ok(None)
    }
    async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
        Ok(Vec::new())
    }
    async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
        Ok("s".to_owned())
    }
    async fn find_sms_log_for_callback(
        &self,
        _: &str,
    ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
        Ok(None)
    }
    async fn update_sms_log_status(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<(), DbError> {
        Ok(())
    }
    async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
        Ok("c".to_owned())
    }
    async fn find_call_log_for_callback(
        &self,
        _: &str,
    ) -> Result<Option<CallLogCallbackRecord>, DbError> {
        Ok(None)
    }
    async fn update_call_log_status(
        &self,
        _: &str,
        _: &str,
        _: Option<&str>,
        _: Option<&str>,
    ) -> Result<(), DbError> {
        Ok(())
    }
    async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
        Ok("w".to_owned())
    }
    async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
        Ok(None)
    }
    async fn list_user_push_devices(&self, _: &str) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        Ok(Vec::new())
    }
    async fn find_incoming_call_policy(
        &self,
        _: &str,
    ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
        Ok(None)
    }
    async fn is_phone_number_attached(&self, _: &str) -> Result<bool, DbError> {
        Ok(false)
    }
    async fn attach_policy_phone_number(
        &self,
        _: &AttachPolicyPhoneNumber<'_>,
    ) -> Result<String, DbError> {
        Ok("r".to_owned())
    }
    async fn list_policy_phone_numbers(
        &self,
        _: &str,
    ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
        Ok(Vec::new())
    }
    async fn delete_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }
    async fn clear_legacy_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }
    async fn find_preview_incident(
        &self,
        _: &str,
        _: &str,
        _: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        Ok(None)
    }
    async fn list_preview_status_pages(
        &self,
        _: &str,
        _: &[String],
        _: &[String],
        _: &str,
        _: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        Ok(PreviewStatusPagesResult::default())
    }
    async fn load_global_telegram_config(&self) -> Result<GlobalTelegramConfig, DbError> {
        Ok(GlobalTelegramConfig {
            bot_token: Some("123:ABC".to_owned()),
            bot_username: Some("bot".to_owned()),
            webhook_secret_token: None,
            poll_for_updates: true,
        })
    }
}

#[tokio::test]
async fn telegram_polling_busy_conflict_webhook_removal_and_confirm_refusal() -> TestResult {
    let rl = VerificationCodeRateLimit::new(
        Arc::new(InMemoryRateLimitStore::new()),
        VerificationCodeRateLimitConfig::default(),
    );
    let store = PollingTestStore;
    let sem = Semaphore::in_process();

    // 1. Busy when polling lock is already held
    let held = sem
        .lock(LockRequest {
            lock_timeout: Some(POLL_LOCK_TIMEOUT),
            acquire_attempts_limit: Some(1),
            ..LockRequest::new(POLL_LOCK_NAMESPACE, TELEGRAM_POLL_JOB_NAME)
        })
        .await?;
    let busy_client = TelegramClient::new("http://127.0.0.1:1");
    let busy_res = run_telegram_polling(&sem, &busy_client, &store, Some(&rl), 15).await?;
    assert_eq!(busy_res.outcome, TelegramPollOutcome::Busy);
    sem.release(&held).await?;

    // 2. Network fetch failure against closed port (twice exercises repeated-failure suppression)
    let fail1 = run_telegram_polling(&sem, &busy_client, &store, Some(&rl), 15).await?;
    assert_eq!(fail1.outcome, TelegramPollOutcome::Failed);
    let fail2 = run_telegram_polling(&sem, &busy_client, &store, Some(&rl), 15).await?;
    assert_eq!(fail2.outcome, TelegramPollOutcome::Failed);

    // 3. Mock Telegram server: 409 conflict, 500 refused, 409 webhook + deleteWebhook 500, confirm 500
    let mode = Arc::new(AtomicUsize::new(0));
    let confirm_seen = Arc::new(AtomicBool::new(false));
    let app = Router::new()
        .route(
            "/bot{tok}/getUpdates",
            any({
                let mode = Arc::clone(&mode);
                let confirm_seen = Arc::clone(&confirm_seen);
                move |Json(body): Json<Value>| {
                    let mode = Arc::clone(&mode);
                    let confirm_seen = Arc::clone(&confirm_seen);
                    async move {
                        if body.get("offset").is_some() {
                            confirm_seen.store(true, Ordering::SeqCst);
                            return (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "ok": false, "description": "confirm refused" })),
                            );
                        }
                        match mode.load(Ordering::SeqCst) {
                            0 => (
                                StatusCode::CONFLICT,
                                Json(json!({ "ok": false, "description": "terminated by other getUpdates request" })),
                            ),
                            1 => (
                                StatusCode::INTERNAL_SERVER_ERROR,
                                Json(json!({ "ok": false, "description": "internal error" })),
                            ),
                            2 => (
                                StatusCode::CONFLICT,
                                Json(json!({ "ok": false, "description": "can't use getUpdates method while webhook is active" })),
                            ),
                            _ => (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "result": [{ "update_id": 100, "message": { "chat": { "id": 1 }, "text": "hello" } }]
                                })),
                            ),
                        }
                    }
                }
            }),
        )
        .route(
            "/bot{tok}/deleteWebhook",
            any(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "description": "cannot delete webhook" })),
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client = TelegramClient::new(&base);

    for m in [0, 1, 2] {
        mode.store(m, Ordering::SeqCst);
        let r = run_telegram_polling(&sem, &client, &store, Some(&rl), 15).await?;
        assert_eq!(r.outcome, TelegramPollOutcome::Failed);
    }
    mode.store(3, Ordering::SeqCst);
    let ok_res = run_telegram_polling(&sem, &client, &store, Some(&rl), 15).await?;
    assert_eq!(ok_res.outcome, TelegramPollOutcome::Polled);
    assert!(confirm_seen.load(Ordering::SeqCst));

    server.abort();
    Ok(())
}

#[tokio::test]
async fn wave_g_mqtt_exhaustion_bot_posts_org_images_sns_confirm_and_user_groups_errors(
) -> TestResult {
    // 1. custom_channel MQTT 3-attempt connection-refused exhaustion
    let dead = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead.local_addr()?.port();
    drop(dead);
    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let mqtt_cfg = CustomChannelConfig {
        id: Some(Uuid::new_v4()),
        name: "Closed MQTT".to_owned(),
        transport: "mqtt".to_owned(),
        webhook_url: None,
        secret: None,
        delivery_health: None,
        mqtt: Some(MqttChannelConfig {
            broker_url: format!("mqtt://127.0.0.1:{dead_port}"),
            topic_template: "oneuptime/alerts/{{event}}".to_owned(),
            qos: 1,
            retain: false,
            client_id_prefix: "ou-test".to_owned(),
            username: None,
            password: None,
            ca_cert_pem: None,
            client_cert_pem: None,
            client_key_pem: None,
        }),
    };
    let mqtt_out = send_custom_channel(
        &ssrf,
        &mqtt_cfg,
        "test",
        &json!({ "event": "test" }),
        Some([Duration::from_millis(1), Duration::from_millis(1)]),
    )
    .await;
    assert!(!mqtt_out.delivered);
    assert_eq!(mqtt_out.attempts, 3);
    assert_eq!(
        mqtt_out.failure,
        Some(CustomChannelFailure::ConnectionRefused)
    );

    // 2. Signed Amazon SNS SubscriptionConfirmation with SubscribeURL (router/email_handlers.rs)
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_der = private_key.public_key().as_der()?;
    let public_pem = format!(
        "-----BEGIN PUBLIC KEY-----\n{}\n-----END PUBLIC KEY-----\n",
        STANDARD.encode(public_der.as_ref())
    );
    let sns_topic = "arn:aws:sns:us-east-1:123456789012:wave-g-confirm";
    let sns_cert_url = "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-waveg.pem";
    let sub_url = format!("http://127.0.0.1:{dead_port}/confirm");
    let token = "tok-confirm-1";
    let message_text = "You have chosen to subscribe";
    let timestamp = "2026-12-21T00:00:00.000Z";
    let string_to_sign = format!(
        "Message\n{message_text}\nMessageId\nmsg-sub-1\nSubscribeURL\n{sub_url}\nTimestamp\n{timestamp}\nToken\n{token}\nTopicArn\n{sns_topic}\nType\nSubscriptionConfirmation\n"
    );
    let mut sig = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        string_to_sign.as_bytes(),
        &mut sig,
    )?;
    let sns_body = json!({
        "Type": "SubscriptionConfirmation",
        "MessageId": "msg-sub-1",
        "Token": token,
        "TopicArn": sns_topic,
        "Message": message_text,
        "SubscribeURL": sub_url,
        "Timestamp": timestamp,
        "SignatureVersion": "2",
        "Signature": STANDARD.encode(&sig),
        "SigningCertURL": sns_cert_url,
    });
    let sns_app = router(NotificationRouterState {
        email_event_secrets: EmailEventSecrets {
            sns_allowed_topic_arns: vec![sns_topic.to_owned()],
            sns_cert_pem_by_url: HashMap::from([(sns_cert_url.to_owned(), public_pem)]),
            ..EmailEventSecrets::default()
        },
        ..NotificationRouterState::default()
    });
    let sns_resp = send(
        &sns_app,
        Request::builder()
            .method("POST")
            .uri("/email/events/amazon-ses")
            .header("content-type", "application/json")
            .body(Body::from(sns_body.to_string()))?,
    )
    .await?;
    assert_eq!(sns_resp.status, StatusCode::UNAUTHORIZED);
    assert!(sns_resp
        .error()?
        .contains("SNS SubscribeURL is not a valid Amazon SNS confirmation URL"));

    // 3. Live PG + mock Slack/Entra server for WorkspaceBotPosts Enterprise org / inline images /
    //    thread_not_found AND WorkspaceUserGroupManager error paths + closed-pool engine fallbacks
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let secret = "wave-g2-enc-secret";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'WG2 Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("wg2-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    let post_calls = Arc::new(AtomicUsize::new(0));
    let mock_api = Router::new()
        .route(
            "/slack/{method}",
            any({
                let post_calls = Arc::clone(&post_calls);
                move |axum::extract::Path(method): axum::extract::Path<String>| {
                    let post_calls = Arc::clone(&post_calls);
                    async move {
                        match method.as_str() {
                            "conversations.info" => (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "channel": { "id": "C_ORG1", "name": "ops-org" }
                                })),
                            ),
                            "files.getUploadURLExternal" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "missing_scope" })),
                            ),
                            "chat.postMessage" => {
                                let n = post_calls.fetch_add(1, Ordering::SeqCst);
                                if n == 0 {
                                    (
                                        StatusCode::OK,
                                        Json(json!({ "ok": false, "error": "thread_not_found" })),
                                    )
                                } else if n == 1 {
                                    (
                                        StatusCode::OK,
                                        Json(json!({
                                            "ok": true,
                                            "channel": "C_ORG1",
                                            "ts": "1700000100.000100"
                                        })),
                                    )
                                } else {
                                    (
                                        StatusCode::OK,
                                        Json(
                                            json!({ "ok": false, "error": "workspace_not_added" }),
                                        ),
                                    )
                                }
                            }
                            "usergroups.list" => (
                                StatusCode::OK,
                                Json(json!({ "ok": false, "error": "paid_only" })),
                            ),
                            _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                        }
                    }
                }
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            any(|| async {
                (
                    StatusCode::UNAUTHORIZED,
                    Json(json!({
                        "error": "invalid_client",
                        "error_description": "AADSTS7000215: bad secret"
                    })),
                )
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_api).await;
    });

    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES
             ($1, $2, 'Slack', 'T_DEFAULT', $3, $4, NOW(), NOW(), 1),
             ($5, $2, 'MicrosoftTeams', 'tenant-wg2', $6, $7, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ou_crypto::encrypt("xoxb-wg2", secret))
    .bind(json!({
        "teamId": "T_DEFAULT",
        "botUserId": "UBOT_WG2",
        "isEnterpriseGrid": true,
        "enterpriseId": "E_ORG1",
        "enterpriseName": "Acme Org",
        "availableWorkspaces": {
            "T_DEFAULT": { "id": "T_DEFAULT", "name": "Main WS" }
        },
        "availableWorkspacesUpdatedAt": Utc::now().to_rfc3339()
    }))
    .bind(Uuid::new_v4())
    .bind(ou_crypto::encrypt("ms-wg2", secret))
    .bind(json!({ "teamId": "team-wg2", "serviceUrl": base }))
    .execute(&pool)
    .await?;

    let slack_client = SlackClient::new(format!("{base}/slack"), false);
    let mut teams_client = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_client.sign_in_origin_override = Some(base.clone());
    teams_client.graph_origin_override = Some(base.clone());

    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_slack_client(slack_client.clone())
        .with_teams_client(teams_client.clone())
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("cid".to_owned()),
            client_secret: Some("csec".to_owned()),
            tenant_id: None,
        })
        .with_ssrf_policy(ssrf);

    // 3a. Slack Enterprise org workspace-not-added when posting by channel_name to unknown team_id
    let img_blocks = vec![PostBlock::Markdown(
        "Alert ![chart](data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=)"
            .to_owned(),
    )];
    let chan_names = vec!["ops".to_owned()];
    let mut org_post = BotPost::new(WorkspaceType::Slack, &img_blocks);
    org_post.channel_names = &chan_names;
    org_post.team_id = Some("T_UNKNOWN");
    let org_resp = posts.post(project_id, &org_post).await;
    assert_eq!(org_resp.errors.len(), 1);

    // 3b. Slack post by channel_id with inline image upload + thread_not_found fallback (is_thread_gone = true)
    let chan_ids = vec!["C_ORG1".to_owned()];
    let thread_map = HashMap::from([("C_ORG1".to_owned(), "1700000000.000001".to_owned())]);
    let mut thread_post = BotPost::new(WorkspaceType::Slack, &img_blocks);
    thread_post.channel_ids = &chan_ids;
    thread_post.threads = Some(&thread_map);
    let thread_resp = posts.post(project_id, &thread_post).await;
    assert_eq!(thread_resp.threads.len(), 1);
    assert!(thread_resp.threads[0].is_thread_gone);

    // 3c. Slack post returning workspace_not_added error on chat.postMessage
    let mut not_added_post = BotPost::new(WorkspaceType::Slack, &img_blocks);
    not_added_post.channel_ids = &chan_ids;
    not_added_post.team_id = Some("T_UNKNOWN");
    let na_resp = posts.post(project_id, &not_added_post).await;
    assert_eq!(na_resp.errors.len(), 1);

    // 3d. WorkspaceUserGroupManager: Slack ask() error (paid_only) & Teams graph_token() error (401)
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service))
        .with_slack(&slack_client)
        .with_teams(
            teams_client,
            TeamsAppCredentials {
                client_id: Some("cid".to_owned()),
                client_secret: Some("csec".to_owned()),
                tenant_id: None,
            },
        );
    let mgr = WorkspaceUserGroupManager::new(&engine);
    let root_props = InteractionProps::root();
    let slack_avail = mgr
        .available(GroupWorkspace::Slack, None, project_id, &root_props)
        .await;
    assert!(slack_avail.is_err());
    let teams_avail = mgr
        .available(
            GroupWorkspace::MicrosoftTeams,
            Some("team-wg2"),
            project_id,
            &root_props,
        )
        .await;
    assert!(teams_avail.is_err());

    // 3e. Closed-pool engine DB error fallbacks (groups_following_schedules, request_sync_for_*)
    pool.close().await;
    let fake_id = Uuid::new_v4();
    assert!(groups_following_schedules(&pool, &[fake_id])
        .await
        .is_empty());
    assert_eq!(request_sync_for_schedules(&pool, &[fake_id]).await, 0);
    assert_eq!(request_sync_for_groups(&pool, &[fake_id]).await, 0);

    srv.abort();
    Ok(())
}
