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
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_auth::account_mail::{AccountMailer, ExtendedAccountMail, ExtendedAccountMailKind};
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan,
    ResolvedApiKey, SsoCheckStatus, UserSessionClaims,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_crypto::hmac_sha256_hex;
use ou_db_pg::props::PlanType;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceType};
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_model_hooks::DashboardUrl;
use ou_notifications::account_mailer::NotificationAccountMailer;
use ou_notifications::chat_members::{member_props, ChatRefusal};
use ou_notifications::custom_channel::{
    send_custom_channel, CustomChannelConfig, CustomChannelFailure, MqttChannelConfig,
};
use ou_notifications::delivery_reports::{
    count_email_event, count_whatsapp_report, ReportedMessage,
};
use ou_notifications::email::{HttpMailApi, SmtpOAuthConfig, SmtpOAuthGrant, SmtpOAuthService};
use ou_notifications::email_color::template_variables;
use ou_notifications::email_providers::{
    AmazonSesTransport, GraphOAuth, MailgunRegion, MailgunTransport, MicrosoftGraphTransport,
    PostmarkTransport,
};
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::ServerEmailEnvironmentReading;
use ou_notifications::email_store::{EmailStore, PgEmailStore};
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::{
    send_signed_webhook_checked, send_unified_push, TelegramClient, UnifiedPushSubscription,
    WebhookCertificateCheck, WhatsAppClient, WhatsAppDeliveryStatus,
};
use ou_notifications::push_support::{
    generate_vapid_key_pair, load_or_create_vapid_keys_via_service, vapid_key_pair_from_b64url,
};
use ou_notifications::remediation_approval::VIEW_APPROVE_REMEDIATION;
use ou_notifications::router::incoming_call::{
    generate_greeting_and_dial_twiml, generate_hangup_twiml, PgIncomingCallStore,
};
use ou_notifications::router::stores::{
    AttachPolicyPhoneNumber, CallLogCallbackRecord, ClaimedTelegramRow, EmailDeliveryEventKind,
    GlobalTelegramConfig, GlobalWhatsAppConfig, NewCallLog, NewMessageLog, NewSmsLog,
    NewWorkspaceLog, NotificationDataStore, PgNotificationDataStore, PolicyPhoneNumberRow,
    PolicyPhoneOwnerRecord, PreviewIncidentRecord, PreviewStatusPagesResult,
    ProjectCallSmsConfigRecord, SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord,
};
use ou_notifications::router::{EmailEventSecrets, NotificationRouterState};
use ou_notifications::rules::UserOnCallPageStatus;
use ou_notifications::sending_health::{
    ProjectSenderType, ProjectSendingOutcome, ProjectSendingPart, ServerSendingChannel,
    ServerSendingOutcome,
};
use ou_notifications::slack::{markdown_to_slack_mrkdwn, SlackClient};
use ou_notifications::smpp_snpp::parse_snpp_response_line;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::teams::{
    build_adaptive_card_v15, MicrosoftTeamsClient, MicrosoftTeamsCloud, TeamsError,
};
use ou_notifications::teams_message_markdown::to_markdown;
use ou_notifications::telegram_polling::{
    run_telegram_polling, TelegramPollOutcome, POLL_LOCK_NAMESPACE, POLL_LOCK_TIMEOUT,
    TELEGRAM_POLL_JOB_NAME,
};
use ou_notifications::telegram_updates::{TelegramUpdateContext, TelegramVerificationOutcome};
use ou_notifications::telephony_config::{
    fit_notification_sms_for_sending, ServerGatewayConfig, ServerTelephonyConfig,
    NOTIFICATION_SMS_TURN_OFF,
};
use ou_notifications::voice_sms::{
    compute_twilio_signature, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    TelephonyProviderKind, TwilioClient, TwimlStep,
};
use ou_notifications::whatsapp_store::WhatsAppStatusMoved;
use ou_notifications::workspace_app_health::{
    workspace_app_statuses, MicrosoftTeamsAppSettings, SlackAppSettings, WorkspaceApp,
    WorkspaceAppProblem, WorkspaceAppState,
};
use ou_notifications::workspace_app_outcomes::register as register_workspace_app_outcomes;
use ou_notifications::workspace_app_recorder::{
    start_recording_outcomes, WorkspaceAppHealthRecorder,
};
use ou_notifications::workspace_bot_posts::{BotPost, PostBlock, WorkspaceBotPosts};
use ou_notifications::workspace_channel_links::matrix_channel_url;
use ou_notifications::workspace_channel_members::{
    ChannelMembers, ChannelRecord, ChannelState, StoredChannel,
};
use ou_notifications::workspace_connection::ProjectAuth;
use ou_notifications::workspace_refusal::{describe_matrix_refusal, describe_teams_error};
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

    // 1. email_store::PgEmailStore::load_branding with White-Label license gate (A5-T5-03)
    //    and valid vs invalid brandingLogo URLs.
    let community_email_store = PgEmailStore::new(Arc::clone(&service));
    let licensed_email_store =
        PgEmailStore::new(Arc::clone(&service)).with_white_label_gate(Arc::new(|| true));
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
        assert!(
            community_email_store
                .saved_email_branding()
                .await?
                .is_none(),
            "community edition must never emit white-label email branding (A5-T5-03)"
        );
        let branding = licensed_email_store.saved_email_branding().await?;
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

#[derive(Debug, Default)]
struct MinimalNotificationStore {
    policy: Option<PolicyPhoneOwnerRecord>,
    service: Option<Arc<PgService>>,
}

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
        Ok(self.policy.clone())
    }
    fn pg_service(&self) -> Option<&Arc<PgService>> {
        self.service.as_ref()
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
    let store = MinimalNotificationStore::default();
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
    assert!(FaultyCallbackStore {
        fail_log_writes: false,
        fail_aux_writes: false,
    }
    .pg_service()
    .is_none());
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
        "isEnterpriseInstall": true,
        "enterpriseId": "E_ORG1",
        "enterpriseName": "Acme Org",
        "defaultWorkspaceId": "T_DEFAULT",
        "workspaces": [
            { "id": "T_DEFAULT", "name": "Main WS" }
        ],
        "workspacesReadAt": Utc::now().to_rfc3339()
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

#[tokio::test]
async fn wave_h_members_withheld_debug_redaction_whatsapp_templates_teams_errors_and_router_guards(
) -> TestResult {
    // 1. UserOnCallPageStatus::as_str() across all 9 variants
    for (st, expected) in [
        (UserOnCallPageStatus::Scheduled, "Scheduled"),
        (UserOnCallPageStatus::Started, "Started"),
        (UserOnCallPageStatus::Executing, "Executing"),
        (UserOnCallPageStatus::Completed, "Completed"),
        (UserOnCallPageStatus::Acknowledged, "Acknowledged"),
        (UserOnCallPageStatus::PassedOn, "Passed On"),
        (UserOnCallPageStatus::Escalated, "Escalated"),
        (UserOnCallPageStatus::Error, "Error"),
        (UserOnCallPageStatus::AlreadyPaged, "Already Paged"),
    ] {
        assert_eq!(st.as_str(), expected);
    }

    // 2. delivery_reports::count_email_event (complaint, delivered, bounced)
    let reported = ReportedMessage {
        provider: DeliveryProvider::SendGrid,
        config: DeliveryConfig::Server,
        is_on_call_page: true,
        project_id: Some("proj-1"),
        written_at: Some(Utc::now()),
    };
    count_email_event(false, true, reported, None);
    count_email_event(true, false, reported, None);
    count_email_event(false, false, reported, Some("550 bounced".to_owned()));

    // 2b. fit_notification_sms_for_sending (trimming turn-off footer fits into 1 SMS segment)
    //     + parse_snpp_response_line malformed lines + VAPID key pair mismatch
    let body_140 = "A".repeat(140);
    let sms_with_footer = format!("{body_140} {NOTIFICATION_SMS_TURN_OFF}");
    assert_eq!(fit_notification_sms_for_sending(&sms_with_footer), body_140);
    assert!(parse_snpp_response_line("250no-space").is_err());
    assert!(parse_snpp_response_line("ab").is_err());
    let vp1 = generate_vapid_key_pair()?;
    let vp2 = generate_vapid_key_pair()?;
    assert!(vapid_key_pair_from_b64url(&vp1.public_key, &vp2.private_key).is_err());

    // 3. Debug redaction on AmazonSesTransport, MicrosoftGraphTransport, PostmarkTransport, TelegramUpdateContext
    let ses = AmazonSesTransport {
        region: "us-east-1".to_owned(),
        access_key_id: "AKIA_SECRET_KEY".to_owned(),
        secret_access_key: "SUPER_SECRET_SES".to_owned(),
        session_token: Some("SES_SESS_TOK".to_owned()),
        base_url: None,
        api: HttpMailApi::default(),
    };
    let ses_dbg = format!("{ses:?}");
    assert!(ses_dbg.contains("AmazonSesTransport"));
    assert!(!ses_dbg.contains("SUPER_SECRET_SES"));
    assert!(!ses_dbg.contains("SES_SESS_TOK"));

    let graph = MicrosoftGraphTransport {
        access_token: "GRAPH_SECRET_TOK".to_owned(),
        oauth: None,
        base_url: "https://graph.microsoft.com".to_owned(),
        api: HttpMailApi::default(),
    };
    let graph_dbg = format!("{graph:?}");
    assert!(graph_dbg.contains("MicrosoftGraphTransport"));
    assert!(!graph_dbg.contains("GRAPH_SECRET_TOK"));

    let postmark = PostmarkTransport {
        server_token: "PM_SECRET_TOK".to_owned(),
        base_url: "https://api.postmarkapp.com".to_owned(),
        api: HttpMailApi::default(),
    };
    let pm_dbg = format!("{postmark:?}");
    assert!(pm_dbg.contains("PostmarkTransport"));
    assert!(!pm_dbg.contains("PM_SECRET_TOK"));

    let min_store = MinimalNotificationStore::default();
    let tg_cli = TelegramClient::new("http://127.0.0.1:1");
    let tg_ctx = TelegramUpdateContext {
        store: &min_store,
        rate_limit: None,
        client: &tg_cli,
        bot_token: Some("123:SECRET_TG"),
        code_expiry_minutes: 15,
    };
    let tg_dbg = format!("{tg_ctx:?}");
    assert!(tg_dbg.contains("TelegramUpdateContext"));
    assert!(!tg_dbg.contains("SECRET_TG"));

    // 4. workspace_refusal::describe_teams_error unknown code / HTML / plain / empty body
    let err_plain = TeamsError::Api {
        status_code: 418,
        code: None,
        message: "Teapot refused".to_owned(),
    };
    assert!(describe_teams_error(&err_plain).contains("Teapot refused"));
    let err_html = TeamsError::Api {
        status_code: 418,
        code: Some("CustomCode".to_owned()),
        message: "<html><body>Oops</body></html>".to_owned(),
    };
    assert!(describe_teams_error(&err_html).contains("CustomCode"));
    let err_empty = TeamsError::Api {
        status_code: 418,
        code: None,
        message: "   ".to_owned(),
    };
    assert!(!describe_teams_error(&err_empty).is_empty());

    // 5. Mock HTTP server for WhatsApp templates_status (all priority statuses), Teams create_team_channel 403,
    //    Slack ChannelMembers email lookup + pending invitee withheld, Mattermost non-JSON answer
    let mock_app = Router::new()
        .route(
            "/v23.0/{waba}/message_templates",
            get(|| async {
                Json(json!({
                    "data": [
                        { "name": "oneuptime_created_alert", "status": "REJECTED", "language": "en", "category": "UTILITY", "rejected_reason": "POLICY" },
                        { "name": "oneuptime_created_alert", "status": "DISABLED", "language": "en" },
                        { "name": "oneuptime_created_alert", "status": "PAUSED", "language": "en" },
                        { "name": "oneuptime_created_alert", "status": "IN_APPEAL", "language": "en" },
                        { "name": "oneuptime_created_alert", "status": "PENDING", "language": "en" },
                        { "name": "oneuptime_created_alert", "status": "APPROVED", "language": "en" },
                        { "name": "oneuptime_created_alert", "status": "OTHER_UNKNOWN", "language": "en" }
                    ]
                }))
            }),
        )
        .route(
            "/v1.0/teams/{team}/channels",
            post(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "error": { "code": "Forbidden", "message": "No Teams channel permission" } })),
                )
            }),
        )
        .route(
            "/slack/{method}",
            any(|axum::extract::Path(method): axum::extract::Path<String>, body: String| async move {
                match method.as_str() {
                    "conversations.info" => (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "channel": { "id": "C_CM1", "name": "inc-cm", "is_private": true, "is_archived": false }
                        })),
                    ),
                    "conversations.members" => (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "members": ["U_BY_EMAIL", "U_WITHHELD", "UBOT_CM"]
                        })),
                    ),
                    "users.info" => {
                        if body.contains("U_BY_EMAIL") {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "user": {
                                        "id": "U_BY_EMAIL",
                                        "name": "emailuser",
                                        "real_name": "Email User",
                                        "profile": { "email": "byemail@cm.test" }
                                    }
                                })),
                            )
                        } else if body.contains("U_WITHHELD") {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "user": {
                                        "id": "U_WITHHELD",
                                        "name": "pat",
                                        "real_name": "Pat Account",
                                        "profile": { "email": "pat@cm.test" }
                                    }
                                })),
                            )
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "user": { "id": "UBOT_CM", "is_bot": true, "profile": {} }
                                })),
                            )
                        }
                    }
                    _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                }
            }),
        )
        .route(
            "/api/v4/channels/{cid}",
            get(|axum::extract::Path(cid): axum::extract::Path<String>| async move {
                if cid == "mmchanadd12345678901234567" {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "mmchanadd12345678901234567",
                            "name": "mm-add-chan",
                            "team_id": "mmteam01234567890123456789",
                            "type": "O"
                        }))
                        .into_response(),
                    )
                } else {
                    (StatusCode::OK, "<html>not-json</html>".into_response())
                }
            }),
        )
        .route("/api/v4/users", get(|| async { Json(json!([])) }))
        .route(
            "/api/v4/channels/{cid}/members",
            get(|| async { Json(json!([])) }).post(|Json(body): Json<Value>| async move {
                match body.get("user_id").and_then(Value::as_str).unwrap_or("") {
                    "mmusradd012345678901234567" => (
                        StatusCode::CREATED,
                        Json(json!({ "channel_id": "mmchanadd12345678901234567", "user_id": "mmusradd012345678901234567" })),
                    ),
                    "mmusrntm012345678901234567" => (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "id": "app.team.get_member.missing.app_error", "message": "not in team" })),
                    ),
                    "mmusrnf0012345678901234567" => (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "id": "app.user.missing_account.const", "message": "no user" })),
                    ),
                    "mmusr500012345678901234567" => (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "id": "api.server.error", "message": "boom" })),
                    ),
                    "mmusr400012345678901234567" => (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "id": "api.bad.request", "message": "refused" })),
                    ),
                    _ => (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "id": "api.context.session_expired.app_error", "message": "unauth" })),
                    ),
                }
            }),
        )
        .route(
            "/api/v4/users/email/{email}",
            get(|axum::extract::Path(email): axum::extract::Path<String>| async move {
                match email.as_str() {
                    "mm_add@cm.test" => (
                        StatusCode::OK,
                        Json(json!({ "id": "mmusradd012345678901234567", "username": "mm_add" })),
                    ),
                    "mm_ntm@cm.test" => (
                        StatusCode::OK,
                        Json(json!({ "id": "mmusrntm012345678901234567", "username": "mm_ntm" })),
                    ),
                    "mm_nf@cm.test" => (
                        StatusCode::OK,
                        Json(json!({ "id": "mmusrnf0012345678901234567", "username": "mm_nf" })),
                    ),
                    "mm_500@cm.test" => (
                        StatusCode::OK,
                        Json(json!({ "id": "mmusr500012345678901234567", "username": "mm_500" })),
                    ),
                    "mm_400@cm.test" => (
                        StatusCode::OK,
                        Json(json!({ "id": "mmusr400012345678901234567", "username": "mm_400" })),
                    ),
                    "mm_unauth@cm.test" => (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "id": "api.context.session_expired.app_error", "message": "unauth" })),
                    ),
                    _ => (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "id": "app.user.get_by_email.app_error", "message": "missing" })),
                    ),
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    // 5a. WhatsApp templates_status priority resolution across all statuses
    let wa = WhatsAppClient::new(base.clone());
    let tpl_status = wa.templates_status(META_TOKEN, "123456789012345").await?;
    assert!(tpl_status.total_required > 0);

    // 5b. Teams create_team_channel 403 API error
    let mut teams_cli = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_cli.graph_origin_override = Some(base.clone());
    let tc_err = teams_cli
        .create_team_channel("gtok", "team-1", "inc-1", None)
        .await;
    assert!(matches!(
        tc_err,
        Err(TeamsError::Api {
            status_code: 403,
            ..
        })
    ));

    // 6. Live Postgres: WorkspaceAppHealthRecorder::from_lookup, ChannelMembers (email lookup + withheld + Teams NotConnected + Mattermost unreadable),
    //    Mattermost closed-port post failure, phone_numbers auth guards, incoming_call alt-secret Forbidden, Slack remediation missing fix!
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        srv.abort();
        return Ok(());
    };
    let recorder = WorkspaceAppHealthRecorder::from_lookup(pool.clone(), |_| None);
    recorder.clear_cache();

    let secret = "wave-h-enc-secret";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = Uuid::new_v4();
    let user_email = Uuid::new_v4();
    let user_withheld = Uuid::new_v4();
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'WH Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("wh-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    for (uid, name, email) in [
        (user_email, "Email Member", "byemail@cm.test"),
        (user_withheld, "Pat Account", "pat@cm.test"),
    ] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(name)
        .bind(email)
        .bind(format!("whu-{}", uid.simple()))
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Ops', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_id)
    .bind(project_id)
    .bind(format!("wht-{}", team_id.simple()))
    .execute(&pool)
    .await?;
    // Accepted member (matched via email in Slack!)
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_email)
    .execute(&pool)
    .await?;
    // Unaccepted invitee (triggers withheld()!)
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName", "inviteeEmail", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, FALSE, 'Pending Pat', 'pending-pat@cm.test', NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_id)
    .bind(user_withheld)
    .execute(&pool)
    .await?;
    // WorkspaceUserAuthToken for user_withheld so Slack maps U_WITHHELD -> user_withheld -> withheld()
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken"
           ("_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'Slack', 'U_WITHHELD', $4, '{}'::jsonb, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_withheld)
    .bind(ou_crypto::encrypt("utok", secret))
    .execute(&pool)
    .await?;
    // Project auth tokens for Slack & Mattermost (NO MicrosoftTeams token -> triggers Teams NotConnected!)
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES
             ($1, $2, 'Slack', 'T_CM1', $3, $4, NOW(), NOW(), 1),
             ($5, $2, 'Mattermost', 'mm-team-cm', $6, $7, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ou_crypto::encrypt("xoxb-cm", secret))
    .bind(json!({ "teamId": "T_CM1", "botUserId": "UBOT_CM" }))
    .bind(Uuid::new_v4())
    .bind(ou_crypto::encrypt("mm-cm", secret))
    .bind(json!({ "serverUrl": base, "teamId": "mmteam01234567890123456789", "botUserId": "mmbot012345678901234567890" }))
    .execute(&pool)
    .await?;

    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_slack_client(SlackClient::new(format!("{base}/slack"), false))
        .with_ssrf_policy(ssrf);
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
    let stored = vec![
        StoredChannel {
            id: "C_CM1".to_owned(),
            name: "inc-cm".to_owned(),
            workspace_type: WorkspaceType::Slack,
            team_id: Some("T_CM1".to_owned()),
        },
        StoredChannel {
            id: "19:teams-unconn@thread.tacv2".to_owned(),
            name: "teams-ch".to_owned(),
            workspace_type: WorkspaceType::MicrosoftTeams,
            team_id: Some("11111111-1111-1111-1111-111111111111".to_owned()),
        },
        StoredChannel {
            id: "mmchan01234567890123456789".to_owned(),
            name: "mm-bad-json".to_owned(),
            workspace_type: WorkspaceType::Mattermost,
            team_id: Some("mm-team-cm".to_owned()),
        },
    ];
    let read = cm.read(&rec, &stored, Some(user_email)).await?;
    assert_eq!(read.len(), 3);
    assert!(read[0].people.iter().any(|m| m.user_id == Some(user_email)));
    assert_eq!(read[1].state, ChannelState::NotConnected);
    assert_eq!(read[2].state, ChannelState::Unavailable);

    // Calling add() with an unaccepted invitee exercises people::withheld() cleanly!
    let add_withheld = cm
        .add(&rec, &stored, "C_CM1", user_email, &[user_withheld], &[])
        .await?;
    assert!(add_withheld.results.iter().any(|p| p.name == "Pending Pat"));

    // Half-set VAPID env vars return Ok(None) cleanly
    assert!(
        load_or_create_vapid_keys_via_service(&service, Some(&vp1.public_key), None)
            .await?
            .is_none()
    );
    assert!(
        load_or_create_vapid_keys_via_service(&service, None, Some(&vp1.private_key))
            .await?
            .is_none()
    );

    // Mattermost ChannelMembers::add covering Added, NotInTeam, NotFound, TryAgain, Refused, and 401 NotConnected!
    let mut mm_users = Vec::new();
    for email in [
        "mm_add@cm.test",
        "mm_ntm@cm.test",
        "mm_nf@cm.test",
        "mm_500@cm.test",
        "mm_400@cm.test",
        "mm_unauth@cm.test",
    ] {
        let uid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(email)
        .bind(email)
        .bind(format!("mmu-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
        mm_users.push(uid);
    }
    let mm_add_chans = vec![StoredChannel {
        id: "mmchanadd12345678901234567".to_owned(),
        name: "mm-add-chan".to_owned(),
        workspace_type: WorkspaceType::Mattermost,
        team_id: Some("mmteam01234567890123456789".to_owned()),
    }];
    let mm_add_res = cm
        .add(
            &rec,
            &mm_add_chans,
            "mmchanadd12345678901234567",
            user_email,
            &mm_users,
            &[],
        )
        .await?;
    assert!(mm_add_res.results.len() >= 5);
    assert_eq!(mm_add_res.channel_state, Some(ChannelState::NotConnected));

    // Mattermost closed-port refusal (mattermost_matrix.rs L76-81)
    let dead = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead.local_addr()?.port();
    drop(dead);
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = $1
           WHERE "projectId" = $2 AND "workspaceType" = 'Mattermost'"#,
    )
    .bind(json!({ "serverUrl": format!("http://127.0.0.1:{dead_port}"), "teamId": "mmteam01234567890123456789", "botUserId": "mmbot012345678901234567890" }))
    .bind(project_id)
    .execute(&pool)
    .await?;
    let mm_blocks = vec![PostBlock::Markdown("Down".to_owned())];
    let mm_ids = vec!["mmchan01234567890123456789".to_owned()];
    let mut mm_dead = BotPost::new(WorkspaceType::Mattermost, &mm_blocks);
    mm_dead.channel_ids = &mm_ids;
    let mm_dead_res = posts.post(project_id, &mm_dead).await;
    assert!(mm_dead_res
        .errors
        .first()
        .is_some_and(|e| e.error.contains("did not answer")));

    // 7. Router guards:
    //    7a. phone_numbers assert_can_edit_incoming_call_policy: non-UUID policyId on PG store & non-PG store fallback
    let resolver = Arc::new(InMemoryAuthResolver::new("wh-auth-secret"));
    let pid_str = project_id.to_string();
    let uid_str = user_email.to_string();
    resolver.add_project(ProjectAuthState {
        project_id: pid_str.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        &uid_str,
        UserGlobalAccessPermission {
            project_ids: vec![pid_str.clone()],
            global_permissions: vec!["Public".to_owned(), "User".to_owned()],
        },
    );
    resolver.set_user_tenant_permissions(
        &uid_str,
        &pid_str,
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectAdmin")],
        },
        vec![team_id.to_string()],
    );
    let tok = resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id: uid_str.clone(),
            session_id: Some("sess-wh".to_owned()),
            is_master_admin: false,
            exp: Some(Utc::now().timestamp() + 3600),
        })
        .map_err(|e| format!("jwt: {e}"))?;
    let auth_dyn: Arc<dyn AuthResolver> = resolver;

    //    7a. phone_numbers assert_can_edit_incoming_call_policy: non-UUID policyId on PG service & non-PG store fallback
    let bad_id_policy = PolicyPhoneOwnerRecord {
        id: "not-a-uuid".to_owned(),
        project_id: pid_str.clone(),
        project_call_sms_config_id: None,
        routing_phone_number: None,
        call_provider_phone_number_id: None,
    };
    let pg_router = router(
        NotificationRouterState {
            data_store: Some(Arc::new(MinimalNotificationStore {
                policy: Some(bad_id_policy.clone()),
                service: Some(Arc::clone(&service)),
            })),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth_dyn)),
    );
    let r_bad_pol = send(
        &pg_router,
        Request::builder()
            .method("POST")
            .uri("/phone-number/release")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", &pid_str)
            .body(Body::from(
                json!({ "incomingCallPolicyId": Uuid::new_v4().to_string() }).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(r_bad_pol.status, StatusCode::UNPROCESSABLE_ENTITY);

    let min_router = router(
        NotificationRouterState {
            data_store: Some(Arc::new(MinimalNotificationStore {
                policy: Some(bad_id_policy),
                service: None,
            })),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth_dyn)),
    );
    let r_min_pol = send(
        &min_router,
        Request::builder()
            .method("POST")
            .uri("/phone-number/release")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", &pid_str)
            .body(Body::from(
                json!({
                    "incomingCallPolicyId": Uuid::new_v4().to_string()
                })
                .to_string(),
            ))?,
    )
    .await?;
    // A policy with no attached phone numbers now returns 400 (Node PhoneNumber.ts parity, A5-T3-04).
    assert_eq!(r_min_pol.status, StatusCode::BAD_REQUEST);

    //    7b. incoming_call/handlers.rs L394-399: alt_callback_secrets configured (telnyx) without Twilio tokens -> 403 Forbidden
    let ic_pol_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" ("_id", "projectId", "name", "slug", "routingPhoneNumber", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'WH Policy', $3, '+15551112222', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(ic_pol_id)
    .bind(project_id)
    .bind(format!("wh-pol-{}", ic_pol_id.simple()))
    .execute(&pool)
    .await?;
    let pg_data_store = Arc::new(PgNotificationDataStore::new(
        pool.clone(),
        Arc::clone(&service),
    ));
    let mut ic_state = NotificationRouterState {
        twilio_public_base_url: "https://oneuptime.test".to_owned(),
        incoming_call_store: Some(Arc::new(PgIncomingCallStore::new(
            pool.clone(),
            Arc::clone(&pg_data_store) as Arc<dyn NotificationDataStore>,
        ))),
        data_store: Some(pg_data_store),
        ..NotificationRouterState::default()
    };
    ic_state.alt_callback_secrets.telnyx_public_keys = vec!["invalid-key".to_owned()];
    let ic_app = router(ic_state);
    let r_ic = send(
        &ic_app,
        Request::builder()
            .method("POST")
            .uri("/incoming-call/voice")
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from("To=%2B15551112222&From=%2B15553334444"))?,
    )
    .await?;
    assert_eq!(r_ic.status, StatusCode::FORBIDDEN);

    //    7c. router/workspace_common.rs L423-429: Slack remediation press for missing fix by unconnected & connected Slack users
    let signing_secret = "wh-slack-signing-secret";
    let slack_app = router(
        NotificationRouterState {
            slack_signing_secret: Some(signing_secret.to_owned()),
            slack_client: Some(Arc::new(SlackClient::new(format!("{base}/slack"), false))),
            data_store: Some(Arc::new(PgNotificationDataStore::new(
                pool.clone(),
                Arc::clone(&service),
            ))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(auth_dyn),
    );
    let ts = Utc::now().timestamp().to_string();
    for slack_uid in ["U_NOT_CONNECTED", "U_WITHHELD"] {
        let payload = json!({
            "type": "block_actions",
            "team": { "id": "T_CM1" },
            "user": { "id": slack_uid },
            "channel": { "id": "C_CM1" },
            "response_url": format!("{base}/slack/response"),
            "actions": [{
                "action_id": VIEW_APPROVE_REMEDIATION,
                "value": Uuid::new_v4().to_string()
            }]
        })
        .to_string();
        let form = format!(
            "payload={}",
            url::form_urlencoded::byte_serialize(payload.as_bytes()).collect::<String>()
        );
        let sig = format!(
            "v0={}",
            hmac_sha256_hex(
                signing_secret.as_bytes(),
                format!("v0:{ts}:{form}").as_bytes()
            )
        );
        let resp = send(
            &slack_app,
            Request::builder()
                .method("POST")
                .uri("/api/slack/interactive")
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-slack-request-timestamp", &ts)
                .header("x-slack-signature", sig)
                .body(Body::from(form))?,
        )
        .await?;
        assert_eq!(resp.status, StatusCode::OK);
    }

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn wave_i_account_mailer_colors_mailgun_sip_bot_posts_teams_matrix_and_manager_views(
) -> TestResult {
    // 1. email_color::template_variables
    let vars_ok = template_variables("severity", Some("#ff0000"));
    assert_eq!(vars_ok.len(), 2);
    assert_eq!(vars_ok[0].0, "severityColor");
    assert!(template_variables("severity", Some("not-a-color")).is_empty());

    // 2. Mock HTTP server for Mailgun 500, SIP gateway 500, Slack Enterprise org (removed workspace +
    //    no-team search), Mattermost short post ID, Matrix 403 alias, Teams thread_gone + install check!
    let teams_post_calls = Arc::new(AtomicUsize::new(0));
    let mock_app = Router::new()
        .route(
            "/v3/domains/{domain}",
            get(|| async {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "message": "mailgun down" })),
                )
            }),
        )
        .route(
            "/test",
            post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "sip gateway down") }),
        )
        .route(
            "/slack/{method}",
            any(|axum::extract::Path(method): axum::extract::Path<String>| async move {
                match method.as_str() {
                    "conversations.list" => (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "channels": [{ "id": "C_ORG_FOUND", "name": "ops-org", "is_archived": false }]
                        })),
                    ),
                    "conversations.info" => (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "channel": { "id": "C_ORG_REM", "name": "rem-chan" }
                        })),
                    ),
                    "chat.postMessage" => (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "error": "workspace_not_added" })),
                    ),
                    "users.lookupByEmail" => (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "error": "users_not_found" })),
                    ),
                    _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                }
            }),
        )
        .route(
            "/api/v4/channels/{cid}",
            get(|axum::extract::Path(cid): axum::extract::Path<String>| async move {
                Json(json!({
                    "id": cid,
                    "name": "mm-short-chan",
                    "team_id": "mmteam01234567890123456789",
                    "type": "O"
                }))
            }),
        )
        .route(
            "/api/v4/posts",
            post(|| async { (StatusCode::CREATED, Json(json!({ "id": "short" }))) }),
        )
        .route(
            "/_matrix/client/v3/directory/room/{alias}",
            get(|| async {
                (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "errcode": "M_FORBIDDEN", "error": "alias forbidden" })),
                )
            }),
        )
        .route(
            "/{tenant}/oauth2/v2.0/token",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "access_token": "ms-tok", "expires_in": 3600 })),
                )
            }),
        )
        .route(
            "/v1.0/teams/{team}/channels",
            get(|| async {
                (
                    StatusCode::OK,
                    Json(json!({
                        "value": [{
                            "id": "19:chan1@thread.tacv2",
                            "displayName": "ops-teams",
                            "membershipType": "standard"
                        }]
                    })),
                )
            }),
        )
        .route(
            "/v1.0/teams/{team}/installedApps",
            get(|| async { (StatusCode::OK, Json(json!({ "value": [] }))) }),
        )
        .route(
            "/v3/conversations/{conv}/activities",
            post({
                let teams_post_calls = Arc::clone(&teams_post_calls);
                move || {
                    let teams_post_calls = Arc::clone(&teams_post_calls);
                    async move {
                        if teams_post_calls.fetch_add(1, Ordering::SeqCst) == 0 {
                            (
                                StatusCode::NOT_FOUND,
                                Json(json!({ "error": { "code": "ConversationNotFound", "message": "Message not found" } })),
                            )
                        } else {
                            (StatusCode::CREATED, Json(json!({ "id": "act-new-1" })))
                        }
                    }
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock_app).await;
    });

    // 2a. Mailgun ask_about_credentials HTTP 500 -> Unchecked
    let mut mg_api = HttpMailApi::default();
    mg_api.max_attempts = 1;
    let mg = MailgunTransport {
        domain: "mg.example.test".to_owned(),
        api_key: "key-123".to_owned(),
        region: MailgunRegion::Us,
        base_url: base.clone(),
        api: mg_api,
    };
    let mg_chk = mg.ask_about_credentials().await;
    assert!(mg_chk
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("HTTP 500")));

    // 2b. SIP voice gateway test HTTP 500 -> TelephonyError::Provider
    let disp = AlternativeTelephonyDispatcher::new().with_ssrf_policy(SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    });
    let sip_cfg = AlternativeProviderConfig {
        kind: TelephonyProviderKind::SipVoiceGateway,
        base_url: base.clone(),
        api_key: "sip-secret".to_owned(),
        from: "+15550001111".to_owned(),
        timeout_ms: Some(5_000),
        reject_unauthorized: Some(true),
        ..AlternativeProviderConfig::default()
    };
    assert!(disp.test_sip_voice_gateway(&sip_cfg).await.is_err());

    // 3. Live PG tests: account_mailer send_extended, start_recording_outcomes, WorkspaceBotPosts
    //    (Slack org removedWorkspace & no-team search, Mattermost bad post ID & SSRF blocked, Matrix 403 alias,
    //    Teams not-in-installedTeams install check & thread-gone fallback), WorkspaceUserGroupManager missing user!
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        srv.abort();
        return Ok(());
    };
    start_recording_outcomes(pool.clone(), |_| None);
    register_workspace_app_outcomes(None);

    let secret = "wave-i-enc-secret";
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret.to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let mail_svc = MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(ProviderMailTransports::new(
            Arc::clone(&cache),
            EgressPolicy::new(true),
        )),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://app.test".to_owned(),
    );
    let mailer = NotificationAccountMailer::new(mail_svc, "https://app.test");
    for (kind, subject) in [
        (
            ExtendedAccountMailKind::StatusPageForgotPassword,
            "Password Reset Request for Acme Status",
        ),
        (
            ExtendedAccountMailKind::StatusPageMagicLink,
            "Sign in to Acme Status",
        ),
        (
            ExtendedAccountMailKind::PrivateUserForgotPassword,
            "Password Reset Request for Portal",
        ),
        (
            ExtendedAccountMailKind::PrivateUserPasswordChanged,
            "Password changed",
        ),
        (
            ExtendedAccountMailKind::StatusPageInvitation,
            "Invited to Status Page",
        ),
    ] {
        mailer
            .send_extended(ExtendedAccountMail {
                kind,
                to: "u@example.test".to_owned(),
                subject: subject.to_owned(),
                link: Some("https://app.test/l".to_owned()),
                home_url: None,
                resource_name: None,
                project_id: None,
                origin: None,
                status_page_delivery: None,
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
            })
            .await;
    }

    let project_id = Uuid::new_v4();
    let sched_id = Uuid::new_v4();
    let grp_id = Uuid::new_v4();
    let ghost_uid = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'WI Proj', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("wi-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt", "version")
           VALUES
             ($1, $2, 'Slack', 'E_WI1', $3, $4, NOW(), NOW(), 1),
             ($5, $2, 'Mattermost', 'mmteam01234567890123456789', $6, $7, NOW(), NOW(), 1),
             ($8, $2, 'Matrix', 'matrix.test', $9, $10, NOW(), NOW(), 1),
             ($11, $2, 'MicrosoftTeams', 'tenant-wi', $12, $13, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(ou_crypto::encrypt("xoxb-wi", secret))
    .bind(json!({
        "teamId": "T_DEF",
        "botUserId": "UBOT_WI",
        "isEnterpriseInstall": true,
        "enterpriseId": "E_WI1",
        "enterpriseName": "WI Org",
        "defaultWorkspaceId": "T_DEF",
        "workspaces": [{ "id": "T_DEF", "name": "Def WS" }],
        "removedWorkspaces": [{ "id": "T_REM", "name": "Removed WS" }],
        "workspacesReadAt": Utc::now().to_rfc3339()
    }))
    .bind(Uuid::new_v4())
    .bind(ou_crypto::encrypt("mm-wi", secret))
    .bind(json!({ "serverUrl": base, "teamId": "mmteam01234567890123456789", "botUserId": "mmbot012345678901234567890" }))
    .bind(Uuid::new_v4())
    .bind(ou_crypto::encrypt("mx-wi", secret))
    .bind(json!({ "homeserverUrl": base, "botUserId": "@bot:matrix.test" }))
    .bind(Uuid::new_v4())
    .bind(ou_crypto::encrypt("ms-wi", secret))
    .bind(json!({
        "teamId": "team-wi-installed",
        "botId": "bot-wi",
        "serviceUrl": base,
        "installedTeams": {
            "team-wi-installed": {
                "id": "19:team-wi@thread.tacv2",
                "graphTeamId": "team-wi-installed",
                "serviceUrl": base,
                "name": "Installed Team"
            }
        },
        "availableTeams": {
            "team-wi-uninstalled": { "id": "team-wi-uninstalled", "name": "Uninstalled Team" },
            "team-wi-installed": { "id": "team-wi-installed", "name": "Installed Team" }
        }
    }))
    .execute(&pool)
    .await?;

    let ssrf = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let mut teams_cli = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    teams_cli.sign_in_origin_override = Some(base.clone());
    teams_cli.graph_origin_override = Some(base.clone());
    teams_cli.retry_base_delay = Duration::from_millis(1);
    teams_cli.retry_max_delay = Duration::from_millis(5);
    let slack_cli = SlackClient::new(format!("{base}/slack"), false);
    let posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
        .with_slack_client(slack_cli.clone())
        .with_teams_client(teams_cli.clone())
        .with_teams_app(TeamsAppCredentials {
            client_id: Some("teams-cid".to_owned()),
            client_secret: Some("teams-csec".to_owned()),
            tenant_id: None,
        })
        .with_ssrf_policy(ssrf);

    let blocks = vec![PostBlock::Markdown(r"Wave I \*escaped\* alert".to_owned())];
    // 3a. Slack Enterprise org channel search with team_id: None (mod.rs L1494-1497) + workspace_not_added on removed workspace (L1314-1318)
    let org_cnames = vec!["ops-org".to_owned()];
    let mut slack_org_search = BotPost::new(WorkspaceType::Slack, &blocks);
    slack_org_search.channel_names = &org_cnames;
    let r_search = posts.post(project_id, &slack_org_search).await;
    assert_eq!(r_search.errors.len(), 1);

    let rem_cids = vec!["C_ORG_REM".to_owned()];
    let mut slack_rem = BotPost::new(WorkspaceType::Slack, &blocks);
    slack_rem.channel_ids = &rem_cids;
    slack_rem.team_id = Some("T_REM");
    let r_rem = posts.post(project_id, &slack_rem).await;
    assert_eq!(r_rem.errors.len(), 1);

    // 3b. Mattermost short post ID refusal (mattermost_matrix.rs L286-289) + SSRF blocked (L57-60)
    let mm_cids = vec!["mmchan01234567890123456789".to_owned()];
    let mut mm_short = BotPost::new(WorkspaceType::Mattermost, &blocks);
    mm_short.channel_ids = &mm_cids;
    let r_mm_short = posts.post(project_id, &mm_short).await;
    assert!(r_mm_short
        .errors
        .first()
        .is_some_and(|e| e.error.contains("could not read")));

    let strict_posts = WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service));
    let r_mm_ssrf = strict_posts.post(project_id, &mm_short).await;
    assert!(!r_mm_ssrf.errors.is_empty());

    // 3c. Matrix 403 on room alias lookup (mattermost_matrix.rs L621-624)
    let mx_cnames = vec!["#forbidden:matrix.test".to_owned()];
    let mut mx_forb = BotPost::new(WorkspaceType::Matrix, &blocks);
    mx_forb.channel_names = &mx_cnames;
    let r_mx = posts.post(project_id, &mx_forb).await;
    assert_eq!(r_mx.errors.len(), 1);

    // 3d. Teams: (i) uninstalled team checks Graph installedApps & returns bot_not_in_team_message,
    //            (ii) installed team with thread_id hits 404 MessageNotFound -> is_thread_gone = true!
    let teams_cnames = vec!["ops-teams".to_owned()];
    let mut teams_uninst = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    teams_uninst.channel_names = &teams_cnames;
    teams_uninst.team_id = Some("team-wi-uninstalled");
    let r_uninst = posts.post(project_id, &teams_uninst).await;
    assert_eq!(r_uninst.errors.len(), 1);

    let teams_threads =
        HashMap::from([("19:chan1@thread.tacv2".to_owned(), "1700000001".to_owned())]);
    let mut teams_post = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    teams_post.channel_names = &teams_cnames;
    teams_post.team_id = Some("team-wi-installed");
    teams_post.threads = Some(&teams_threads);
    let r_teams = posts.post(project_id, &teams_post).await;
    assert_eq!(r_teams.threads.len(), 1, "r_teams={r_teams:?}");
    assert!(r_teams.threads[0].is_thread_gone);

    // 3e. WorkspaceUserGroupManager::views_for_schedule with missing User row in syncState (manager.rs L406-409)
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'WI Sched', $3, NOW(), NOW(), 1)"#,
    )
    .bind(sched_id)
    .bind(project_id)
    .bind(format!("wi-sch-{}", sched_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserGroup"
           ("_id", "projectId", "workspaceType", "workspaceGroupId", "workspaceTeamId", "name", "handle", "syncState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Slack', 'S_WI1', 'T_DEF', 'WI Group', 'wi-group', $3, NOW(), NOW(), 1)"#,
    )
    .bind(grp_id)
    .bind(project_id)
    .bind(json!({
        "members": [{ "userId": ghost_uid.to_string(), "workspaceUserId": "U_GHOST" }],
        "leftOut": [{ "userId": ghost_uid.to_string(), "reason": "not-found" }],
        "isTurnedOff": false,
        "checkedAt": Utc::now().to_rfc3339()
    }))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserGroupOnCallDutyPolicySchedule" ("workspaceUserGroupId", "onCallDutyPolicyScheduleId")
           VALUES ($1, $2)"#,
    )
    .bind(grp_id)
    .bind(sched_id)
    .execute(&pool)
    .await?;
    let engine = WorkspaceUserGroupSync::new(pool.clone(), Arc::clone(&service))
        .with_slack(&slack_cli)
        .with_teams(teams_cli, TeamsAppCredentials::default());
    let mgr = WorkspaceUserGroupManager::new(&engine);
    let views = mgr
        .views_for_schedule(sched_id, project_id, &InteractionProps::root())
        .await?;
    assert_eq!(views.len(), 1);
    assert_eq!(views[0].members[0].user_id, ghost_uid.to_string());
    assert_eq!(views[0].members[0].name, "");

    // Sync the Slack Enterprise org group directly (hits engine.rs organization::workspace_id_for_calls & ChainGuard!)
    let _synced = engine.sync_now(grp_id).await;

    // 3f. Teams post to connected chat whose serviceUrl points at dead port (teams.rs post_cards_in_teams_chat Err mapping)
    let dead_teams = TcpListener::bind("127.0.0.1:0").await?;
    let dead_teams_port = dead_teams.local_addr()?.port();
    drop(dead_teams);
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = $1
           WHERE "projectId" = $2 AND "workspaceType" = 'MicrosoftTeams'"#,
    )
    .bind(json!({
        "teamId": "team-wi-installed",
        "botId": "bot-wi",
        "serviceUrl": base,
        "availableChats": {
            "19:deadchat@thread.v2": {
                "id": "19:deadchat@thread.v2",
                "serviceUrl": format!("http://127.0.0.1:{dead_teams_port}")
            }
        }
    }))
    .bind(project_id)
    .execute(&pool)
    .await?;
    let dead_chats = vec!["19:deadchat@thread.v2".to_owned()];
    let mut chat_post = BotPost::new(WorkspaceType::MicrosoftTeams, &blocks);
    chat_post.chat_ids = &dead_chats;
    let r_dead_chat = posts.post(project_id, &chat_post).await;
    assert_eq!(r_dead_chat.errors.len(), 1);

    // 3g. Slack ChannelMembers::add twice for an unknown email -> 1st caches NO_ACCOUNT, 2nd hits cached NO_ACCOUNT!
    let missing_uid = Uuid::new_v4();
    let team_wi = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Missing', 'missing@wi.test', $2, NOW(), NOW(), 1)"#,
    )
    .bind(missing_uid)
    .bind(format!("wim-{}", missing_uid.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'WI Team', $3, NOW(), NOW(), 1)"#,
    )
    .bind(team_wi)
    .bind(project_id)
    .bind(format!("wit-{}", team_wi.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(team_wi)
    .bind(missing_uid)
    .execute(&pool)
    .await?;
    let cm_wi = ChannelMembers::new(
        posts.clone(),
        pool.clone(),
        Arc::clone(&cache),
        DashboardUrl::new(true, "app.test"),
    );
    let rec_wi = ChannelRecord {
        kind: WorkspaceEventType::Incident,
        id: Uuid::new_v4(),
        project_id,
    };
    let stored_wi = vec![StoredChannel {
        id: "C_ORG_REM".to_owned(),
        name: "rem-chan".to_owned(),
        workspace_type: WorkspaceType::Slack,
        team_id: Some("T_DEF".to_owned()),
    }];
    let _a1 = cm_wi
        .add(
            &rec_wi,
            &stored_wi,
            "C_ORG_REM",
            missing_uid,
            &[missing_uid],
            &[],
        )
        .await?;
    let _a2 = cm_wi
        .add(
            &rec_wi,
            &stored_wi,
            "C_ORG_REM",
            missing_uid,
            &[missing_uid],
            &[],
        )
        .await?;

    srv.abort();
    Ok(())
}

#[tokio::test]
async fn wave_j_cards_table_credentials_checks_ssrf_empty_ips_and_no_store_router_guards(
) -> TestResult {
    // 1. teams/cards.rs Markdown table + pipe-row without delimiter + teams_message_markdown multi-paragraph list item
    let card = build_adaptive_card_v15(
        "Table Card",
        "Intro\n\n| Service | State |\n|---|---|\n| API | Up |\n| DB | Degraded |\n\n| No | Delim |\n| Just | Pipes |",
        &[],
        20_000,
        true,
    );
    assert!(card["body"].as_array().is_some_and(|b| b.len() >= 2));
    let teams_list_md = to_markdown(
        &json!({
            "body": {
                "contentType": "html",
                "content": "<ul><li><p>First line</p><p>Second line</p></li></ul><blockquote><p>Q1</p><p>Q2</p></blockquote>"
            }
        }),
        false,
    );
    assert!(teams_list_md.contains("First line"));
    assert!(teams_list_md.contains("Second line"));

    // 1b. slack/client.rs conversations_invite batch fallback (partial failure -> retries 1-by-1)
    let inv_calls = Arc::new(AtomicUsize::new(0));
    let slack_inv_app = Router::new().route(
        "/slack/conversations.invite",
        post({
            let inv_calls = Arc::clone(&inv_calls);
            move || {
                let inv_calls = Arc::clone(&inv_calls);
                async move {
                    match inv_calls.fetch_add(1, Ordering::SeqCst) {
                        0 => (
                            StatusCode::OK,
                            Json(json!({ "ok": false, "error": "user_not_found" })),
                        ),
                        1 => (
                            StatusCode::OK,
                            Json(json!({ "ok": false, "error": "already_in_channel" })),
                        ),
                        _ => (
                            StatusCode::OK,
                            Json(json!({ "ok": false, "error": "cant_invite_self" })),
                        ),
                    }
                }
            }
        }),
    );
    let il = TcpListener::bind("127.0.0.1:0").await?;
    let ibase = format!("http://{}", il.local_addr()?);
    let isrv = tokio::spawn(async move {
        let _ = axum::serve(il, slack_inv_app).await;
    });
    let sc_inv = SlackClient::new(format!("{ibase}/slack"), false);
    let failed_inv = sc_inv
        .conversations_invite("xoxb-1", "C1", &["U1".to_owned(), "U2".to_owned()])
        .await?;
    assert_eq!(failed_inv, vec!["U2".to_owned()]);
    isrv.abort();

    // 1c. router/alt_callbacks/handlers.rs guard matrix: data_store=None, not-found, wrong-token,
    //     invalid JSON, Azure ACS wrong secret & single-object envelope across SMS & Call alt callbacks!
    let mut alt_no_store_state = NotificationRouterState::default();
    alt_no_store_state
        .alt_callback_secrets
        .aws_webhook_verify_tokens = vec!["aws-tok".to_owned()];
    alt_no_store_state
        .alt_callback_secrets
        .azure_webhook_secrets = vec!["acs-sec-1".to_owned()];
    let alt_no_store = router(alt_no_store_state);

    let mut alt_min_state = NotificationRouterState {
        data_store: Some(Arc::new(MinimalNotificationStore::default())),
        ..NotificationRouterState::default()
    };
    alt_min_state.alt_callback_secrets.aws_webhook_verify_tokens = vec!["aws-tok".to_owned()];
    alt_min_state.alt_callback_secrets.azure_webhook_secrets = vec!["acs-sec-1".to_owned()];
    let alt_min = router(alt_min_state);

    let mut alt_faulty_state = NotificationRouterState {
        data_store: Some(Arc::new(FaultyCallbackStore {
            fail_log_writes: false,
            fail_aux_writes: false,
        })),
        ..NotificationRouterState::default()
    };
    alt_faulty_state.alt_callback_secrets.plivo_auth_tokens = vec!["plivo-tok".to_owned()];
    alt_faulty_state.alt_callback_secrets.azure_webhook_secrets = vec!["acs-sec-1".to_owned()];
    let alt_faulty = router(alt_faulty_state);

    for path in [
        "/sms/telnyx-status-callback/sms-1/wrong-tok",
        "/sms/vonage-status-callback/sms-1/wrong-tok",
        "/sms/plivo-status-callback/sms-1/wrong-tok",
        "/sms/sinch-status-callback/sms-1/wrong-tok",
        "/call/telnyx-status-callback/call-1/wrong-tok",
        "/call/vonage-status-callback/call-1/wrong-tok",
        "/call/plivo-status-callback/call-1/wrong-tok",
    ] {
        for app in [&alt_no_store, &alt_min, &alt_faulty] {
            let r = send(
                app,
                Request::builder()
                    .method("POST")
                    .uri(path)
                    .header("content-type", "application/json")
                    .body(Body::from("{}"))?,
            )
            .await?;
            assert_eq!(r.status, StatusCode::FORBIDDEN, "path={path}");
        }
    }
    // Plivo SMS & Call with valid callback token ("cb-tok-1") but invalid Plivo signature -> 403
    for path in [
        "/sms/plivo-status-callback/sms-1/cb-tok-1",
        "/call/plivo-status-callback/call-1/cb-tok-1",
    ] {
        let r = send(
            &alt_faulty,
            Request::builder()
                .method("POST")
                .uri(path)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-plivo-signature-v2", "bad-sig")
                .header("x-plivo-signature-v2-nonce", "12345")
                .body(Body::from("Status=delivered"))?,
        )
        .await?;
        assert_eq!(r.status, StatusCode::FORBIDDEN, "plivo path={path}");
    }
    // AWS SNS invalid JSON -> 400; delivery.status + delivery.messageId shape -> 200
    let r_aws_bad = send(
        &alt_no_store,
        Request::builder()
            .method("POST")
            .uri("/sms/aws-status-callback/aws-tok")
            .header("content-type", "application/json")
            .body(Body::from("not-json"))?,
    )
    .await?;
    assert_eq!(r_aws_bad.status, StatusCode::BAD_REQUEST);
    let r_aws_shape = send(
        &alt_min,
        Request::builder()
            .method("POST")
            .uri("/sms/aws-status-callback/aws-tok")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "delivery": { "status": "SUCCESS", "messageId": "aws-m1" }
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(r_aws_shape.status, StatusCode::OK);
    // Azure ACS SMS: wrong secret -> 403, invalid JSON -> 400, single JSON object -> 200
    assert_eq!(
        send(
            &alt_no_store,
            Request::builder()
                .method("POST")
                .uri("/sms/azure-acs-events/wrong-sec")
                .header("content-type", "application/json")
                .body(Body::from("[]"))?,
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        send(
            &alt_no_store,
            Request::builder()
                .method("POST")
                .uri("/sms/azure-acs-events/acs-sec-1")
                .header("content-type", "application/json")
                .body(Body::from("not-json"))?,
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        send(
            &alt_min,
            Request::builder()
                .method("POST")
                .uri("/sms/azure-acs-events/acs-sec-1")
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "eventType": "Microsoft.Communication.SMSDeliveryReportReceived",
                        "data": { "messageId": "acs-1", "deliveryStatus": "Delivered" }
                    })
                    .to_string(),
                ))?,
        )
        .await?
        .status,
        StatusCode::OK
    );

    // 2. messaging_push/webhooks.rs domain with empty resolved_ips -> SsrfBlocked
    let default_ssrf = SsrfPolicy::default();
    let up_sub = UnifiedPushSubscription {
        endpoint: "https://push.example.com/notify".to_owned(),
        p256dh: "AAAA".to_owned(),
        auth: "BBBB".to_owned(),
        distributor: None,
    };
    assert!(
        send_unified_push(&default_ssrf, &up_sub, Vec::new(), b"{}", "normal")
            .await
            .is_err()
    );
    assert!(send_signed_webhook_checked(
        &default_ssrf,
        "https://hooks.example.com/alert",
        Vec::new(),
        None,
        Some("test"),
        &json!({ "ok": true }),
        [Duration::from_millis(1), Duration::from_millis(1)],
        &WebhookCertificateCheck::default(),
    )
    .await
    .is_err());

    // 3. email_providers/credentials_check.rs: SES invalid region + SES AccessDenied/500 + Graph OAuth transport failure
    let ses_bad_region = AmazonSesTransport {
        region: "not a valid region!".to_owned(),
        access_key_id: "AKIA1234567890123456".to_owned(),
        secret_access_key: "secret".to_owned(),
        session_token: None,
        base_url: None,
        api: HttpMailApi::default(),
    };
    assert!(ses_bad_region
        .ask_about_credentials()
        .await
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("Amazon SES could not be checked")));

    let ses_mode = Arc::new(AtomicUsize::new(0));
    let ses_app = Router::new().route(
        "/v2/email/account",
        get({
            let ses_mode = Arc::clone(&ses_mode);
            move || {
                let ses_mode = Arc::clone(&ses_mode);
                async move {
                    if ses_mode.fetch_add(1, Ordering::SeqCst) == 0 {
                        (
                            StatusCode::FORBIDDEN,
                            Json(json!({ "code": "AccessDeniedException", "message": "no read" })),
                        )
                    } else {
                        (
                            StatusCode::INTERNAL_SERVER_ERROR,
                            Json(json!({ "code": "InternalFailure", "message": "oops" })),
                        )
                    }
                }
            }
        }),
    );
    let sl = TcpListener::bind("127.0.0.1:0").await?;
    let sbase = format!("http://{}", sl.local_addr()?);
    let ssrv = tokio::spawn(async move {
        let _ = axum::serve(sl, ses_app).await;
    });
    let mut fast_api = HttpMailApi::default();
    fast_api.max_attempts = 1;
    let ses_mock = AmazonSesTransport {
        region: "us-east-1".to_owned(),
        access_key_id: "AKIA1234567890123456".to_owned(),
        secret_access_key: "secret".to_owned(),
        session_token: None,
        base_url: Some(sbase),
        api: fast_api,
    };
    assert!(ses_mock
        .ask_about_credentials()
        .await
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("IAM identity")));
    assert!(ses_mock
        .ask_about_credentials()
        .await
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("HTTP 500")));
    ssrv.abort();

    let dead = TcpListener::bind("127.0.0.1:0").await?;
    let dead_port = dead.local_addr()?.port();
    drop(dead);
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(16));
    let graph_oauth_fail = MicrosoftGraphTransport {
        access_token: String::new(),
        oauth: Some(GraphOAuth {
            service: SmtpOAuthService::new(Arc::clone(&cache)).with_ssrf_policy(SsrfPolicy {
                allow_private_networks: true,
                allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                ..SsrfPolicy::default()
            }),
            config: SmtpOAuthConfig {
                client_id: "cid".to_owned(),
                token_url: format!("http://127.0.0.1:{dead_port}/token"),
                scope: "https://graph.microsoft.com/.default".to_owned(),
                grant: SmtpOAuthGrant::ClientCredentials {
                    client_secret: "csec".to_owned(),
                },
            },
        }),
        base_url: format!("http://127.0.0.1:{dead_port}"),
        api: HttpMailApi::default(),
    };
    assert!(graph_oauth_fail
        .ask_about_credentials()
        .await
        .reason
        .as_deref()
        .is_some_and(|r| r.contains("Microsoft Graph could not be checked")));

    // 4. Router no-data_store & smtp-config/test validation guards (user_routes, phone_numbers, subscriber_preview)
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    let resolver = Arc::new(InMemoryAuthResolver::new("wj-auth-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        &user_id,
        UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: vec!["Public".to_owned(), "User".to_owned()],
        },
    );
    resolver.set_user_tenant_permissions(
        &user_id,
        &project_id,
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions: vec![UserPermission::allow("ProjectOwner")],
        },
        Vec::new(),
    );
    let tok = resolver
        .sign_user_jwt(&UserSessionClaims {
            user_id: user_id.clone(),
            session_id: Some("sess-wj".to_owned()),
            is_master_admin: false,
            exp: Some(Utc::now().timestamp() + 3600),
        })
        .map_err(|e| format!("jwt: {e}"))?;
    let auth_dyn: Arc<dyn AuthResolver> = resolver;

    // 4a. phone_numbers /release, subscriber-notification-preview /preview & /send-test with data_store: None
    let no_store_app =
        router(NotificationRouterState::default().with_auth_resolver(Arc::clone(&auth_dyn)));
    let r_rel = send(
        &no_store_app,
        Request::builder()
            .method("POST")
            .uri("/phone-number/release")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", &project_id)
            .body(Body::from(
                json!({ "incomingCallPolicyId": Uuid::new_v4().to_string() }).to_string(),
            ))?,
    )
    .await?;
    assert_eq!(r_rel.status, StatusCode::BAD_REQUEST);

    let r_prev = send(
        &no_store_app,
        Request::builder()
            .method("POST")
            .uri("/subscriber-notification-preview/preview")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", &project_id)
            .body(Body::from(
                json!({
                    "event": "IncidentPublicNoteCreated",
                    "incidentId": Uuid::new_v4().to_string(),
                    "note": "Public note"
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(r_prev.status, StatusCode::NOT_FOUND);

    let r_send_test = send(
        &no_store_app,
        Request::builder()
            .method("POST")
            .uri("/subscriber-notification-preview/send-test")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {tok}"))
            .header("tenantid", &project_id)
            .body(Body::from(
                json!({
                    "statusPageId": Uuid::new_v4().to_string(),
                    "event": "IncidentCreated",
                    "title": "Outage",
                    "description": "Details"
                })
                .to_string(),
            ))?,
    )
    .await?;
    assert_eq!(r_send_test.status, StatusCode::BAD_REQUEST);

    // 4b. /smtp-config/test with mail_service: Some(...) and missing / non-UUID smtpConfigId
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig::default(),
    ));
    let mail_svc = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(svc)),
        Arc::new(ProviderMailTransports::new(cache, EgressPolicy::new(true))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://app.test".to_owned(),
    ));
    let smtp_app = router(
        NotificationRouterState {
            mail_service: Some(mail_svc),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(auth_dyn),
    );
    for body in [
        json!({ "toEmail": "a@example.test" }),
        json!({ "smtpConfigId": "not-a-uuid", "toEmail": "a@example.test" }),
    ] {
        let r = send(
            &smtp_app,
            Request::builder()
                .method("POST")
                .uri("/smtp-config/test")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {tok}"))
                .header("tenantid", &project_id)
                .body(Body::from(body.to_string()))?,
        )
        .await?;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }

    Ok(())
}
