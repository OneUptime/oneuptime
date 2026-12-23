//! Wave A integration tests covering remaining uncovered router branches:
//! - `router::project_test_sends` across all alternative telephony providers (capable & incapable)
//!   plus Twilio validation/error paths and `NO_POSTGRES`
//! - `router::user_routes` (`CallAndSmsGateway` server-test SMS & Call accepted/refused/empty,
//!   GlobalConfig Twilio fallback, Push not-set-up & recipient refusal, SMTP test gone/incomplete,
//!   `/server-test/send` invalid inputs, `/server-aws-identity`)
//! - `router::user_routes::phone_numbers` (validation, RBAC, config/server Twilio fallbacks,
//!   already-attached refusal, purchase DB-error rollback calling Twilio DELETE, legacy number
//!   release ok & error, POST body release, internal release errors)
//! - `router::user_routes::subscriber_preview` & `router::stores::pg_previews_and_events`
//!   (all validation errors, all `nothingSentReason` branches, `StatusPageResource` monitor lookup,
//!   user contact / verification / mail service errors, keypad digit pass-on SQL & `OnCallAnswers`
//!   relay, Telegram verification invalid/already-claimed)
//! - `router::sms_call_handlers`, `router::messaging_handlers`, `router::email_handlers`
//!   (held SMS/Call, alt provider dispatch failure updating logs, GlobalConfig Twilio fallback,
//!   call `sayMessage`/`actionUrl` & query-string gather-input, Telegram connect/verify/register
//!   rollback/webhook-info/test error paths, SES SNS signed `Notification` + `GlobalConfig` topic
//!   merge).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::{
    DbError, PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::{PgEmailStore, GLOBAL_CONFIG_ID};
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::{ExpoPushClient, TelegramClient};
use ou_notifications::on_call_answers::{OnCallKeypadAnswers, OnCallKeypadAnswersRelay};
use ou_notifications::project_messaging::ProjectSendChecks;
use ou_notifications::router::stores::{
    AttachPolicyPhoneNumber, CallLogCallbackRecord, NewCallLog, NewSmsLog, NewWorkspaceLog,
    NotificationDataStore, PgNotificationDataStore, PolicyPhoneNumberRow, PolicyPhoneOwnerRecord,
    PreviewIncidentRecord, PreviewStatusPagesResult, ProjectCallSmsConfigRecord,
    SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord,
};
use ou_notifications::router::{AuthResolverSessions, NotificationRouterState};
use ou_notifications::telephony_config::{ServerGatewayConfig, ServerTelephonyConfig};
use ou_notifications::voice_sms::{AlternativeTelephonyDispatcher, TwilioClient};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::router_support::{
    assert_unexplained, delete_with_headers, get_with_headers, post_json, post_json_with_headers,
    router, send, TestResult,
};

type HeaderSet = Vec<(String, String)>;
type ResolverWithHeaders = (Arc<InMemoryAuthResolver>, Vec<HeaderSet>);

fn build_auth_resolver(
    project_id: Uuid,
    users: &[(Uuid, bool, &[&str])],
) -> Result<ResolverWithHeaders, Box<dyn std::error::Error>> {
    let resolver = Arc::new(InMemoryAuthResolver::new("wave-a-auth-secret"));
    let pid = project_id.to_string();
    resolver.add_project(ProjectAuthState {
        project_id: pid.clone(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let exp = chrono::Utc::now().timestamp() + 3600;
    let mut header_sets = Vec::new();
    for (uid, is_ma, perms) in users {
        let uid_str = uid.to_string();
        resolver.set_user_global_permissions(
            &uid_str,
            UserGlobalAccessPermission {
                project_ids: vec![pid.clone()],
                global_permissions: vec!["Public".to_owned(), "User".to_owned()],
            },
        );
        resolver.set_user_tenant_permissions(
            &uid_str,
            &pid,
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: perms.iter().map(|p| UserPermission::allow(*p)).collect(),
            },
            Vec::new(),
        );
        let tok = resolver
            .sign_user_jwt(&UserSessionClaims {
                user_id: uid_str,
                session_id: Some(format!("sess-{}", uid.simple())),
                is_master_admin: *is_ma,
                exp: Some(exp),
            })
            .map_err(|e| format!("jwt sign: {e}"))?;
        header_sets.push(vec![
            ("authorization".to_owned(), format!("Bearer {tok}")),
            ("tenantid".to_owned(), pid.clone()),
        ]);
    }
    Ok((resolver, header_sets))
}

const PUBLIC_BASE: &str = "https://oneuptime.test";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "wave-a-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

fn localhost_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

async fn insert_project(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    enable_sms: bool,
    enable_call: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug",
               "enableSmsNotifications", "enableCallNotifications",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .bind(enable_sms)
    .bind(enable_call)
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_user(
    pool: &PgPool,
    id: Uuid,
    name: &str,
    email: Option<&str>,
    verified: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "name", "email", "slug", "isEmailVerified",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .bind(verified)
    .execute(pool)
    .await?;
    Ok(())
}

async fn spawn_axum(
    app: Router,
) -> Result<(String, tokio::task::JoinHandle<()>), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let handle = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((base, handle))
}

// ============================================================================
// 1. project_test_sends: all alternative providers + Twilio validation errors
// ============================================================================

#[tokio::test]
async fn project_test_sends_covers_all_alternative_providers_and_error_paths() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    insert_project(&pool, project_id, "Proj Test Sends", true, true).await?;
    insert_user(&pool, user_id, "Admin", Some("admin@example.test"), true).await?;

    let fail_mock = Arc::new(AtomicBool::new(false));
    let hit_count = Arc::new(AtomicUsize::new(0));
    let mock_app = Router::new().fallback(any({
        let fail_mock = Arc::clone(&fail_mock);
        let hit_count = Arc::clone(&hit_count);
        move || {
            let fail_mock = Arc::clone(&fail_mock);
            let hit_count = Arc::clone(&hit_count);
            async move {
                hit_count.fetch_add(1, Ordering::SeqCst);
                if fail_mock.load(Ordering::SeqCst) {
                    (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "error": "upstream refused test send" })),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        Json(json!({
                            "id": "ext-123",
                            "message_uuid": ["plivo-1"],
                            "request_uuid": "plivo-call-1",
                            "data": { "id": "telnyx-1", "call_control_id": "telnyx-call-1" },
                            "messages": [{ "status": "0", "message-id": "von-1" }],
                            "uuid": "von-call-1",
                            "callId": "sinch-call-1",
                            "value": [{ "messageId": "acs-1", "successful": true }],
                            "callConnectionProperties": { "callConnectionId": "acs-call-1" },
                            "MessageId": "aws-1",
                            "sid": "SM0001"
                        })),
                    )
                        .into_response()
                }
            }
        }
    }));
    let (mock_url, mock_handle) = spawn_axum(mock_app).await?;

    let (resolver, hdr_sets) =
        build_auth_resolver(project_id, &[(user_id, false, &["ProjectOwner"])])?;
    let admin_hdrs = &hdr_sets[0];
    let admin_refs: Vec<(&str, &str)> = admin_hdrs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();

    // First verify NO_POSTGRES when data_store is absent.
    let no_db_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>),
        ..NotificationRouterState::default()
    };
    let no_db_app = router(no_db_state);
    let r_nodb = post_json_with_headers(
        &no_db_app,
        "/sms/test",
        &admin_refs,
        &json!({ "callSMSConfigId": Uuid::new_v4().to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_nodb.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(r_nodb.error()?.contains("PostgreSQL"));

    let state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&resolver) as Arc<dyn ou_base_api::AuthResolver>),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        twilio_api_base_url_override: Some(mock_url.clone()),
        alternative_dispatcher: Arc::new(
            AlternativeTelephonyDispatcher::new().with_ssrf_policy(localhost_ssrf_policy()),
        ),
        data_store: Some(Arc::new(PgNotificationDataStore::new(
            pool.clone(),
            Arc::clone(&svc),
        ))),
        ..NotificationRouterState::default()
    };
    let app = router(state);

    let insert_cfg = |provider_type: String,
                      used_for: String,
                      twilio_sid: Option<String>,
                      twilio_tok: Option<String>,
                      twilio_from: Option<String>,
                      provider_cfg: Option<Value>,
                      provider_sec: Option<Value>| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "ProjectCallSMSConfig" (
                       "_id", "projectId", "name", "slug", "providerType", "usedFor",
                       "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
                       "providerConfig", "providerSecrets",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,NOW(),NOW(),1)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(format!("cfg-{provider_type}"))
            .bind(format!("cfg-{}", id.simple()))
            .bind(provider_type)
            .bind(used_for)
            .bind(twilio_sid)
            .bind(twilio_tok)
            .bind(twilio_from)
            .bind(provider_cfg)
            .bind(provider_sec.map(|v| v.to_string()))
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    // Missing toPhone & Twilio missing auth token / primary phone number / call failure.
    let tw_no_tok = insert_cfg(
        "Twilio".to_owned(),
        "Calls and SMS".to_owned(),
        Some("AC123".to_owned()),
        None,
        Some("+15550000001".to_owned()),
        None,
        None,
    )
    .await?;
    let r_no_phone = post_json_with_headers(
        &app,
        "/sms/test",
        &admin_refs,
        &json!({ "callSMSConfigId": tw_no_tok.to_string() }),
    )
    .await?;
    assert_eq!(r_no_phone.status, StatusCode::BAD_REQUEST);
    assert!(r_no_phone.error()?.contains("toPhone is required"));

    let r_no_tok = post_json_with_headers(
        &app,
        "/sms/test",
        &admin_refs,
        &json!({ "callSMSConfigId": tw_no_tok.to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_no_tok.status, StatusCode::BAD_REQUEST);
    assert!(r_no_tok.text().contains("twilioAuthToken is required"));

    let tw_no_primary = insert_cfg(
        "Twilio".to_owned(),
        "Calls and SMS".to_owned(),
        Some("AC123".to_owned()),
        Some("tok-123".to_owned()),
        None,
        None,
        None,
    )
    .await?;
    let r_no_primary = post_json_with_headers(
        &app,
        "/call/test",
        &admin_refs,
        &json!({ "callSMSConfigId": tw_no_primary.to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_no_primary.status, StatusCode::BAD_REQUEST);
    assert!(r_no_primary
        .text()
        .contains("twilioPrimaryPhoneNumber is required"));

    let tw_ok = insert_cfg(
        "Twilio".to_owned(),
        "Calls and SMS".to_owned(),
        Some("AC123".to_owned()),
        Some("tok-123".to_owned()),
        Some("+15550000001".to_owned()),
        None,
        None,
    )
    .await?;
    fail_mock.store(true, Ordering::SeqCst);
    let r_tw_call_fail = post_json_with_headers(
        &app,
        "/call/test",
        &admin_refs,
        &json!({ "callSMSConfigId": tw_ok.to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_tw_call_fail.status, StatusCode::BAD_REQUEST);
    fail_mock.store(false, Ordering::SeqCst);

    // Every alternative provider kind: covers all arms of `capabilities(kind)` and `through(provider)`!
    let alt_cases: Vec<(&str, Value, Value, bool, bool)> = vec![
        (
            "Gateway",
            json!({ "url": format!("{mock_url}/gw"), "fromNumber": "+15550000002" }),
            json!({ "secret": "gw-secret" }),
            true,
            true,
        ),
        (
            "HttpTemplate",
            json!({
                "url": format!("{mock_url}/tpl"),
                "urlTemplate": format!("{mock_url}/tpl"),
                "smsUrl": format!("{mock_url}/tpl/sms"),
                "callUrl": format!("{mock_url}/tpl/call"),
                "fromNumber": "+15550000003"
            }),
            json!({ "authToken": "tpl-tok" }),
            true,
            true,
        ),
        (
            "AwsEndUserMessaging",
            json!({
                "region": "us-east-1",
                "fromNumber": "+15550000004",
                "endpointUrl": format!("{mock_url}/aws-eum")
            }),
            json!({ "accessKeyId": "AKIA123", "secretAccessKey": "sec123" }),
            false, // real AWS URL would fail; test capability & config refusal cleanly
            false,
        ),
        (
            "AmazonSns",
            json!({ "region": "us-east-1", "fromNumber": "+15550000005" }),
            json!({ "accessKeyId": "AKIA123", "secretAccessKey": "sec123" }),
            false,
            false, // SNS cannot place voice calls -> covers incapable call branch
        ),
        (
            "Telnyx",
            json!({
                "fromNumber": "+15550000006",
                "connectionId": "conn-1",
                "apiBaseUrl": mock_url
            }),
            json!({ "apiKey": "KEY_TELNYX" }),
            false,
            false,
        ),
        (
            "Vonage",
            json!({ "fromNumber": "+15550000007", "apiBaseUrl": mock_url }),
            json!({ "apiKey": "VKEY", "apiSecret": "VSEC" }),
            false,
            false,
        ),
        (
            "Plivo",
            json!({ "fromNumber": "+15550000008", "apiBaseUrl": mock_url }),
            json!({ "authId": "MA123", "authToken": "PTOK" }),
            false,
            false,
        ),
        (
            "AzureAcs",
            json!({ "fromNumber": "+15550000009", "endpoint": mock_url }),
            json!({ "accessKey": STANDARD.encode(b"0123456789abcdef0123456789abcdef") }),
            true,
            true,
        ),
        (
            "Sinch",
            json!({
                "fromNumber": "+15550000010",
                "servicePlanId": "sp-1",
                "apiBaseUrl": mock_url
            }),
            json!({ "apiToken": "sinch-tok", "appKey": "app-k", "appSecret": STANDARD.encode(b"app-sec") }),
            false,
            false,
        ),
        (
            "Smpp",
            json!({ "host": "127.0.0.1", "port": 2775, "fromNumber": "+15550000011" }),
            json!({ "systemId": "sys", "password": "pw" }),
            false,
            false, // SMPP cannot place voice calls
        ),
        (
            "Snpp",
            json!({ "host": "127.0.0.1", "port": 444, "fromNumber": "+15550000012" }),
            json!({}),
            false,
            false, // SNPP cannot place voice calls
        ),
        (
            "SipVoiceGateway",
            json!({ "gatewayUrl": format!("{mock_url}/sip"), "fromNumber": "+15550000013" }),
            json!({ "sharedSecret": "sip-secret" }),
            false, // SipVoiceGateway cannot send SMS!
            true,
        ),
    ];

    for (prov, pcfg, psec, expect_sms_ok, expect_call_ok) in alt_cases {
        let cid = insert_cfg(
            prov.to_owned(),
            "Calls and SMS".to_owned(),
            None,
            None,
            None,
            Some(pcfg),
            Some(psec),
        )
        .await?;

        let sms_reply = post_json_with_headers(
            &app,
            "/sms/test",
            &admin_refs,
            &json!({ "callSMSConfigId": cid.to_string(), "toPhone": "+15551234567" }),
        )
        .await?;
        if expect_sms_ok {
            assert_eq!(
                sms_reply.status,
                StatusCode::OK,
                "SMS ok failed for {prov}: {}",
                sms_reply.text()
            );
        } else {
            assert_eq!(
                sms_reply.status,
                StatusCode::BAD_REQUEST,
                "expected 400 for SMS {prov}"
            );
        }

        let call_reply = post_json_with_headers(
            &app,
            "/call/test",
            &admin_refs,
            &json!({ "callSMSConfigId": cid.to_string(), "toPhone": "+15551234567" }),
        )
        .await?;
        if expect_call_ok {
            assert_eq!(
                call_reply.status,
                StatusCode::OK,
                "Call ok failed for {prov}: {}",
                call_reply.text()
            );
        } else {
            assert_eq!(
                call_reply.status,
                StatusCode::BAD_REQUEST,
                "expected 400 for Call {prov}"
            );
        }
    }

    // Gateway failure updates log and returns 400 with provider error message.
    let gw_cid = insert_cfg(
        "Gateway".to_owned(),
        "Calls and SMS".to_owned(),
        None,
        None,
        None,
        Some(json!({ "url": format!("{mock_url}/gw-fail"), "fromNumber": "+15550000099" })),
        Some(json!({ "secret": "gw-secret" })),
    )
    .await?;
    fail_mock.store(true, Ordering::SeqCst);
    let r_gw_fail = post_json_with_headers(
        &app,
        "/sms/test",
        &admin_refs,
        &json!({ "callSMSConfigId": gw_cid.to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_gw_fail.status, StatusCode::BAD_REQUEST);
    fail_mock.store(false, Ordering::SeqCst);

    // Project calls disabled -> "Call not placed: Phone calls are off in this project..."
    sqlx::query(r#"UPDATE "Project" SET "enableCallNotifications" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let r_calls_off = post_json_with_headers(
        &app,
        "/call/test",
        &admin_refs,
        &json!({ "callSMSConfigId": gw_cid.to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_calls_off.status, StatusCode::BAD_REQUEST);
    assert!(r_calls_off.error()?.contains("Phone calls are off"));

    let sms_logs: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SmsLog" WHERE "projectId" = $1"#)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
    assert!(sms_logs >= 3, "expected SmsLog entries recorded");
    assert!(hit_count.load(Ordering::SeqCst) >= 4);

    mock_handle.abort();
    Ok(())
}

// ============================================================================
// 2. user_routes: Gateway server-test SMS & Call + Twilio/Push/SMTP/Send errors
// ============================================================================

#[derive(Debug)]
struct GatewayOnlyStore {
    gateway_url: String,
    gateway_secret: String,
    twilio: Option<(String, String, String)>,
    health_recorded: Arc<Mutex<Vec<String>>>,
}

#[async_trait]
impl NotificationDataStore for GatewayOnlyStore {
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
        Ok(Uuid::new_v4().to_string())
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
        Ok(Uuid::new_v4().to_string())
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
        Ok(Uuid::new_v4().to_string())
    }
    async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
        Ok(None)
    }
    async fn list_user_push_devices(&self, _: &str) -> Result<Vec<UserPushDeviceRecord>, DbError> {
        Ok(vec![UserPushDeviceRecord {
            id: Uuid::new_v4().to_string(),
            device_token: "ExponentPushToken[bad-recipient]".to_owned(),
            device_type: "expo".to_owned(),
            device_name: "Phone".to_owned(),
        }])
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
        Err(DbError::Database("simulated persist failure".to_owned()))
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
        _: &ou_db_pg::InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        Ok(None)
    }
    async fn list_preview_status_pages(
        &self,
        _: &str,
        _: &[String],
        _: &[String],
        _: &str,
        _: &ou_db_pg::InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        Ok(PreviewStatusPagesResult::default())
    }
    async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
        let mut cfg = ServerTelephonyConfig::default();
        if !self.gateway_url.is_empty() {
            cfg.gateway = Some(ServerGatewayConfig {
                url: self.gateway_url.clone(),
                secret: self.gateway_secret.clone(),
            });
        }
        if let Some((sid, tok, from)) = &self.twilio {
            cfg.twilio = Some(ou_notifications::telephony_config::ServerTwilioConfig {
                account_sid: sid.clone(),
                auth_token: tok.clone(),
                primary_phone_number: from.clone(),
                secondary_phone_numbers: vec![],
                sms_phone_numbers: vec![],
                used_for: "Calls and SMS".to_owned(),
                call_voice: None,
            });
        }
        Ok(cfg)
    }
    async fn record_server_sending_health(
        &self,
        outcome: &ou_notifications::sending_health::ServerSendingOutcome,
    ) -> Result<(), DbError> {
        self.health_recorded.lock().push(format!("{outcome:?}"));
        Ok(())
    }
}

#[tokio::test]
async fn user_routes_gateway_server_tests_push_smtp_and_aws_identity() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    insert_project(&pool, project_id, "User Routes Proj", true, true).await?;
    insert_user(&pool, user_id, "Admin", Some("admin@example.test"), true).await?;

    // Mock gateway that can return 200, 500 with error, or 500 with empty body.
    let gw_mode = Arc::new(AtomicUsize::new(0)); // 0=ok, 1=refuse msg, 2=refuse empty
    let gw_app = Router::new().fallback(any({
        let gw_mode = Arc::clone(&gw_mode);
        move || {
            let gw_mode = Arc::clone(&gw_mode);
            async move {
                match gw_mode.load(Ordering::SeqCst) {
                    0 => (StatusCode::OK, Json(json!({ "ok": true }))).into_response(),
                    1 => (StatusCode::BAD_GATEWAY, "carrier rejected").into_response(),
                    _ => (StatusCode::BAD_GATEWAY, "").into_response(),
                }
            }
        }
    }));
    let (gw_url, gw_handle) = spawn_axum(gw_app).await?;

    // Mock Expo returning DeviceNotRegistered to exercise Push recipient refusal branch.
    let expo_app = Router::new().fallback(any(|| async {
        (
            StatusCode::OK,
            Json(json!({
                "data": [{
                    "status": "error",
                    "message": "DeviceNotRegistered",
                    "details": { "error": "DeviceNotRegistered" }
                }]
            })),
        )
    }));
    let (expo_url, expo_handle) = spawn_axum(expo_app).await?;

    // Mock Twilio accepting messages/calls for server_cfg.twilio_credentials fallback.
    let tw_app = Router::new().fallback(any(|| async {
        (
            StatusCode::CREATED,
            Json(json!({ "sid": "SM999", "status": "queued" })),
        )
    }));
    let (tw_url, tw_handle) = spawn_axum(tw_app).await?;

    let (resolver, hdr_sets) =
        build_auth_resolver(project_id, &[(user_id, true, &["ProjectOwner"])])?;
    let ma_hdrs = &hdr_sets[0];
    let ma_refs: Vec<(&str, &str)> = ma_hdrs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let auth_dyn: Arc<dyn ou_base_api::AuthResolver> = resolver;
    let sessions = Arc::new(AuthResolverSessions::new(Arc::clone(&auth_dyn)));

    let recorded = Arc::new(Mutex::new(Vec::new()));
    let state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        data_store: Some(Arc::new(GatewayOnlyStore {
            gateway_url: gw_url.clone(),
            gateway_secret: "sec-123".to_owned(),
            twilio: None,
            health_recorded: Arc::clone(&recorded),
        })),
        expo_client: Some(Arc::new(ExpoPushClient::new(
            expo_url.clone(),
            expo_url,
            None,
        ))),
        ..NotificationRouterState::default()
    };
    let app = router(state);

    // Gateway accepted SMS & Call
    let r_sms_ok = post_json_with_headers(
        &app,
        "/server-test/sms",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_sms_ok.status, StatusCode::OK);
    assert_eq!(r_sms_ok.json()?["result"], "accepted");
    assert!(r_sms_ok.text().contains("Call and SMS Gateway"));

    let r_call_ok = post_json_with_headers(
        &app,
        "/server-test/call",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_call_ok.status, StatusCode::OK);
    assert_eq!(r_call_ok.json()?["result"], "accepted");

    // Gateway refused with message
    gw_mode.store(1, Ordering::SeqCst);
    let r_sms_ref = post_json_with_headers(
        &app,
        "/server-test/sms",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_sms_ref.json()?["result"], "refused");
    let r_call_ref = post_json_with_headers(
        &app,
        "/server-test/call",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_call_ref.json()?["result"], "refused");

    // Gateway refused with empty message
    gw_mode.store(2, Ordering::SeqCst);
    let r_sms_empty = post_json_with_headers(
        &app,
        "/server-test/sms",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_sms_empty.json()?["result"], "refused");
    let r_call_empty = post_json_with_headers(
        &app,
        "/server-test/call",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_call_empty.json()?["result"], "refused");

    // Push recipient refusal (DeviceNotRegistered)
    let r_push_ref =
        post_json_with_headers(&app, "/server-test/push", &ma_refs, &json!({})).await?;
    assert_eq!(r_push_ref.status, StatusCode::OK);
    assert_eq!(r_push_ref.json()?["result"], "refused");

    // Validation errors on /server-test/sms, /server-test/call, /server-test/send
    assert_eq!(
        post_json_with_headers(&app, "/server-test/sms", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/sms",
            &ma_refs,
            &json!({ "toPhone": "not-a-phone" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/server-test/call", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "email", "to": "bad-email" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "sms", "to": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "call", "to": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Server-test Call & Push "not-set-up" when neither Twilio/Gateway nor Push is configured.
    let empty_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        ..NotificationRouterState::default()
    };
    let empty_app = router(empty_state);
    let r_call_unset = post_json_with_headers(
        &empty_app,
        "/server-test/call",
        &ma_refs,
        &json!({ "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(r_call_unset.json()?["result"], "not-set-up");
    let r_push_unset =
        post_json_with_headers(&empty_app, "/server-test/push", &ma_refs, &json!({})).await?;
    assert_eq!(r_push_unset.json()?["result"], "not-set-up");

    // GlobalConfig server_cfg.twilio_credentials fallback (no state.twilio_client)
    let tw_fb_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        twilio_api_base_url_override: Some(tw_url),
        data_store: Some(Arc::new(GatewayOnlyStore {
            gateway_url: String::new(),
            gateway_secret: String::new(),
            twilio: Some((
                "AC_SRV".to_owned(),
                "tok_srv".to_owned(),
                "+15550000099".to_owned(),
            )),
            health_recorded: Arc::clone(&recorded),
        })),
        ..NotificationRouterState::default()
    };
    let tw_fb_app = router(tw_fb_state);
    assert_eq!(
        post_json_with_headers(
            &tw_fb_app,
            "/server-test/sms",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    assert_eq!(
        post_json_with_headers(
            &tw_fb_app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );

    // SMTP config test error paths: missing config (gone), wrong project (gone), incomplete config.
    let email_store = Arc::new(PgEmailStore::new(Arc::clone(&svc)));
    let mail_service = Arc::new(MailService::new(
        email_store,
        Arc::new(FailingMailTransports),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        PUBLIC_BASE.to_owned(),
    ));
    let pg_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        data_store: Some(Arc::new(PgNotificationDataStore::new(
            pool.clone(),
            Arc::clone(&svc),
        ))),
        mail_service: Some(mail_service),
        ..NotificationRouterState::default()
    };
    let pg_app = router(pg_state);

    let missing_smtp = Uuid::new_v4();
    let r_gone = post_json_with_headers(
        &pg_app,
        "/smtp-config/test",
        &ma_refs,
        &json!({ "smtpConfigId": missing_smtp.to_string(), "toEmail": "a@example.test" }),
    )
    .await?;
    assert_eq!(r_gone.status, StatusCode::BAD_REQUEST);

    // SMTP config owned by a DIFFERENT project -> gone
    let other_proj = Uuid::new_v4();
    insert_project(&pool, other_proj, "Other Proj", true, true).await?;
    let other_smtp = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" ("_id", "projectId", "name", "slug", "fromEmail", "fromName", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Other', $3, 'from@example.test', 'From', NOW(), NOW(), 1)"#,
    )
    .bind(other_smtp)
    .bind(other_proj)
    .bind(format!("s-{}", other_smtp.simple()))
    .execute(&pool)
    .await?;
    let r_other = post_json_with_headers(
        &pg_app,
        "/smtp-config/test",
        &ma_refs,
        &json!({ "smtpConfigId": other_smtp.to_string(), "toEmail": "a@example.test" }),
    )
    .await?;
    assert_eq!(r_other.status, StatusCode::BAD_REQUEST);

    // Incomplete SMTP config in caller's project (no host/api key)
    let incomplete_smtp = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" ("_id", "projectId", "name", "slug", "transportType", "fromEmail", "fromName", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Incomplete', $3, 'SendGrid', 'from@example.test', 'From', NOW(), NOW(), 1)"#,
    )
    .bind(incomplete_smtp)
    .bind(project_id)
    .bind(format!("s-{}", incomplete_smtp.simple()))
    .execute(&pool)
    .await?;
    let r_inc = post_json_with_headers(
        &pg_app,
        "/smtp-config/test",
        &ma_refs,
        &json!({ "smtpConfigId": incomplete_smtp.to_string(), "toEmail": "a@example.test" }),
    )
    .await?;
    assert_eq!(r_inc.status, StatusCode::BAD_REQUEST);

    // GET /smtp-config/aws-role-setup without AWS credentials -> isAvailable: false
    let r_aws = get_with_headers(&pg_app, "/smtp-config/aws-role-setup", &ma_refs).await?;
    assert_eq!(r_aws.status, StatusCode::OK);
    assert!(r_aws.json()?["externalId"].is_string());

    assert!(recorded.lock().len() >= 6);
    gw_handle.abort();
    expo_handle.abort();
    tw_handle.abort();
    Ok(())
}

// ============================================================================
// 3. phone_numbers: validation, fallbacks, rollback, legacy release & internal
// ============================================================================

#[tokio::test]
async fn phone_numbers_validation_fallbacks_rollback_and_legacy_release() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let viewer_id = Uuid::new_v4();
    insert_project(&pool, project_id, "Phone Proj", true, true).await?;
    insert_user(&pool, user_id, "Owner", Some("owner@example.test"), true).await?;
    insert_user(
        &pool,
        viewer_id,
        "Viewer",
        Some("viewer@example.test"),
        true,
    )
    .await?;

    let twilio_fail_delete = Arc::new(AtomicBool::new(false));
    let twilio_fail_list = Arc::new(AtomicBool::new(false));
    let deleted_sids = Arc::new(Mutex::new(Vec::<String>::new()));

    let tw_app = Router::new()
        .route(
            "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers.json",
            get({
                let fail_list = Arc::clone(&twilio_fail_list);
                move || {
                    let fail_list = Arc::clone(&fail_list);
                    async move {
                        if fail_list.load(Ordering::SeqCst) {
                            (StatusCode::INTERNAL_SERVER_ERROR, "twilio down").into_response()
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({ "incoming_phone_numbers": [] })),
                            )
                                .into_response()
                        }
                    }
                }
            })
            .post(|| async {
                (
                    StatusCode::CREATED,
                    Json(json!({
                        "sid": "PN_ROLLBACK_1",
                        "phone_number": "+15559990001",
                        "friendly_name": "Rollback Test"
                    })),
                )
            }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers/{pn_sid}",
            post(
                |axum::extract::Path((_sid, pn_sid)): axum::extract::Path<(String, String)>| async move {
                    let clean_sid = pn_sid.trim_end_matches(".json").to_owned();
                    (
                        StatusCode::OK,
                        Json(json!({
                            "sid": clean_sid,
                            "phone_number": "+15554443333",
                            "friendly_name": "Existing Test"
                        })),
                    )
                },
            )
            .delete({
                let fail_del = Arc::clone(&twilio_fail_delete);
                let deleted_sids = Arc::clone(&deleted_sids);
                move |axum::extract::Path((_sid, pn_sid)): axum::extract::Path<(String, String)>| {
                    let fail_del = Arc::clone(&fail_del);
                    let deleted_sids = Arc::clone(&deleted_sids);
                    async move {
                        deleted_sids.lock().push(pn_sid);
                        if fail_del.load(Ordering::SeqCst) {
                            (StatusCode::INTERNAL_SERVER_ERROR, "delete failed").into_response()
                        } else {
                            StatusCode::NO_CONTENT.into_response()
                        }
                    }
                }
            }),
        );
    let (tw_url, tw_handle) = spawn_axum(tw_app).await?;

    let (resolver, hdr_sets) =
        build_auth_resolver(project_id, &[(user_id, false, &["ProjectOwner"])])?;
    let owner_hdrs = &hdr_sets[0];
    let owner_refs: Vec<(&str, &str)> = owner_hdrs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let auth_dyn: Arc<dyn ou_base_api::AuthResolver> = resolver;

    let pg_store = Arc::new(PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)));
    let state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        twilio_api_base_url_override: Some(tw_url.clone()),
        data_store: Some(pg_store),
        ..NotificationRouterState::default()
    };
    let app = router(state);

    // 1. Search & list-owned missing projectCallSMSConfigId
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &owner_refs,
            &json!({ "countryCode": "US" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/list-owned", &owner_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );

    // 2. Non-existent config / config without valid Twilio creds
    let bad_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "providerType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'NoCreds', $3, 'Twilio', NOW(), NOW(), 1)"#,
    )
    .bind(bad_cfg_id)
    .bind(project_id)
    .bind(format!("c-{}", bad_cfg_id.simple()))
    .execute(&pool)
    .await?;
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &owner_refs,
            &json!({ "projectCallSMSConfigId": Uuid::new_v4().to_string() })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &owner_refs,
            &json!({ "projectCallSMSConfigId": bad_cfg_id.to_string() })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Valid Twilio config + list-owned Twilio failure -> 500 unexplained
    let ok_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'OkTwilio', $3, 'Twilio', 'AC_OK', 'tok_ok', '+15550000010', NOW(), NOW(), 1)"#,
    )
    .bind(ok_cfg_id)
    .bind(project_id)
    .bind(format!("c-{}", ok_cfg_id.simple()))
    .execute(&pool)
    .await?;
    twilio_fail_list.store(true, Ordering::SeqCst);
    let r_list_fail = post_json_with_headers(
        &app,
        "/phone-number/list-owned",
        &owner_refs,
        &json!({ "projectCallSMSConfigId": ok_cfg_id.to_string() }),
    )
    .await?;
    assert_unexplained(&r_list_fail)?;
    twilio_fail_list.store(false, Ordering::SeqCst);

    // 3. Purchase validation errors
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/purchase", &owner_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/purchase",
            &owner_refs,
            &json!({ "phoneNumber": "+15551112222" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/purchase",
            &owner_refs,
            &json!({ "phoneNumber": "+15551112222", "incomingCallPolicyId": "not-uuid" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/purchase", &owner_refs, &json!({ "phoneNumber": "+15551112222", "incomingCallPolicyId": Uuid::new_v4().to_string() })).await?.status,
        StatusCode::BAD_REQUEST
    );

    // 4. Assign-existing validation errors + already attached + policy missing config
    let policy_no_cfg = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'NoCfg Policy', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_no_cfg)
    .bind(project_id)
    .bind(format!("icp-{}", policy_no_cfg.simple()))
    .execute(&pool)
    .await?;
    let policy_ok = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "projectCallSMSConfigId",
               "routingPhoneNumber", "callProviderPhoneNumberId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Legacy Policy', $3, $4, '+15558887777', 'PN_LEGACY_1', NOW(), NOW(), 1)"#,
    )
    .bind(policy_ok)
    .bind(project_id)
    .bind(format!("icp-{}", policy_ok.simple()))
    .bind(ok_cfg_id)
    .execute(&pool)
    .await?;

    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/assign-existing",
            &owner_refs,
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/assign-existing",
            &owner_refs,
            &json!({ "phoneNumber": "+15551112222" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/assign-existing",
            &owner_refs,
            &json!({ "phoneNumber": "+15551112222", "incomingCallPolicyId": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/assign-existing", &owner_refs, &json!({ "phoneNumber": "+15551112222", "incomingCallPolicyId": Uuid::new_v4().to_string() })).await?.status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/assign-existing", &owner_refs, &json!({ "phoneNumber": "+15551112222", "incomingCallPolicyId": policy_no_cfg.to_string() })).await?.status,
        StatusCode::BAD_REQUEST
    );
    // Attach once, then attaching same number again fails as already attached!
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/assign-existing",
            &owner_refs,
            &json!({
                "phoneNumber": "+15554443333",
                "phoneNumberId": "PN_EXIST_1",
                "incomingCallPolicyId": policy_ok.to_string()
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    let r_dup = post_json_with_headers(
        &app,
        "/phone-number/assign-existing",
        &owner_refs,
        &json!({
            "phoneNumber": "+15554443333",
            "phoneNumberId": "PN_EXIST_1",
            "incomingCallPolicyId": policy_ok.to_string()
        }),
    )
    .await?;
    assert_eq!(r_dup.status, StatusCode::BAD_REQUEST);
    assert!(r_dup.error()?.contains("already attached"));

    // 5. Release validation errors + POST /phone-number/release with body + legacy release (error then ok)
    assert_eq!(
        delete_with_headers(&app, "/phone-number/release/not-a-uuid", &owner_refs)
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        delete_with_headers(
            &app,
            &format!("/phone-number/release/{policy_ok}/not-a-uuid"),
            &owner_refs
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        delete_with_headers(
            &app,
            &format!("/phone-number/release/{}", Uuid::new_v4()),
            &owner_refs
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/phone-number/release", &owner_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );

    // Twilio DELETE fails while releasing attached row -> unexplained 500
    twilio_fail_delete.store(true, Ordering::SeqCst);
    let r_rel_err = post_json_with_headers(
        &app,
        "/phone-number/release",
        &owner_refs,
        &json!({ "incomingCallPolicyId": policy_ok.to_string() }),
    )
    .await?;
    assert_unexplained(&r_rel_err)?;

    // Now allow DELETE -> first call releases child row `PN_EXIST_1`.
    twilio_fail_delete.store(false, Ordering::SeqCst);
    let r_rel_ok = post_json_with_headers(
        &app,
        "/phone-number/release",
        &owner_refs,
        &json!({ "incomingCallPolicyId": policy_ok.to_string() }),
    )
    .await?;
    assert_eq!(r_rel_ok.status, StatusCode::OK);

    // Second call (with no child rows left) hits legacy `PN_LEGACY_1`: first test Twilio error, then success!
    twilio_fail_delete.store(true, Ordering::SeqCst);
    let r_leg_err = post_json_with_headers(
        &app,
        "/phone-number/release",
        &owner_refs,
        &json!({ "incomingCallPolicyId": policy_ok.to_string() }),
    )
    .await?;
    assert_unexplained(&r_leg_err)?;
    twilio_fail_delete.store(false, Ordering::SeqCst);
    let r_leg_ok = post_json_with_headers(
        &app,
        "/phone-number/release",
        &owner_refs,
        &json!({ "incomingCallPolicyId": policy_ok.to_string() }),
    )
    .await?;
    assert_eq!(r_leg_ok.status, StatusCode::OK);
    let cleared: Option<String> = sqlx::query_scalar(
        r#"SELECT "callProviderPhoneNumberId" FROM "IncomingCallPolicy" WHERE "_id" = $1"#,
    )
    .bind(policy_ok)
    .fetch_one(&pool)
    .await?;
    assert!(cleared.is_none());

    // Internal release without projectCallSMSConfigId -> 400 (A5-T3-04: never falls back to global Twilio)
    let r_int_no_cfg = post_json(
        &app,
        "/phone-number/internal/release",
        &json!({ "callProviderPhoneNumberId": "PN_INT_1" }),
    )
    .await?;
    assert_eq!(r_int_no_cfg.status, StatusCode::BAD_REQUEST);
    assert!(r_int_no_cfg
        .error()?
        .contains("projectCallSMSConfigId and callProviderPhoneNumberId are required"));

    // Internal release for a missing/deleted config -> idempotent 200 `{ success: true }`
    let r_int_missing_cfg = post_json(
        &app,
        "/phone-number/internal/release",
        &json!({
            "callProviderPhoneNumberId": "PN_INT_1",
            "projectCallSMSConfigId": Uuid::new_v4().to_string()
        }),
    )
    .await?;
    assert_eq!(r_int_missing_cfg.status, StatusCode::OK);

    // Internal release with valid project config when Twilio DELETE fails -> unexplained 500;
    // also assign-existing without data_store -> 400.
    let no_store_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        twilio_client: Some(Arc::new(TwilioClient::new(
            "AC_FB".to_owned(),
            "tok_fb".to_owned(),
            "+15550000010".to_owned(),
            Some(tw_url.clone()),
        ))),
        ..NotificationRouterState::default()
    };
    let no_store_app = router(no_store_state);
    assert_eq!(
        post_json_with_headers(
            &no_store_app,
            "/phone-number/assign-existing",
            &owner_refs,
            &json!({ "phoneNumber": "+15551112222", "incomingCallPolicyId": policy_ok.to_string() })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    twilio_fail_delete.store(true, Ordering::SeqCst);
    let r_int_fail = post_json(
        &app,
        "/phone-number/internal/release",
        &json!({
            "callProviderPhoneNumberId": "PN_INT_FAIL",
            "projectCallSMSConfigId": ok_cfg_id.to_string()
        }),
    )
    .await?;
    assert_unexplained(&r_int_fail)?;
    twilio_fail_delete.store(false, Ordering::SeqCst);

    // Purchase DB-persist failure triggers Twilio rollback release_number("PN_ROLLBACK_1")!
    #[derive(Debug)]
    struct FailAttachStore {
        inner: PgNotificationDataStore,
    }
    #[async_trait]
    impl NotificationDataStore for FailAttachStore {
        async fn find_call_sms_config(
            &self,
            id: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            self.inner.find_call_sms_config(id).await
        }
        async fn list_project_twilio_auth_tokens(&self, pid: &str) -> Result<Vec<String>, DbError> {
            self.inner.list_project_twilio_auth_tokens(pid).await
        }
        async fn create_sms_log(&self, r: &NewSmsLog) -> Result<String, DbError> {
            self.inner.create_sms_log(r).await
        }
        async fn find_sms_log_for_callback(
            &self,
            id: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            self.inner.find_sms_log_for_callback(id).await
        }
        async fn update_sms_log_status(
            &self,
            id: &str,
            st: &str,
            m: Option<&str>,
            c: Option<&str>,
        ) -> Result<(), DbError> {
            self.inner.update_sms_log_status(id, st, m, c).await
        }
        async fn create_call_log(&self, r: &NewCallLog) -> Result<String, DbError> {
            self.inner.create_call_log(r).await
        }
        async fn find_call_log_for_callback(
            &self,
            id: &str,
        ) -> Result<Option<CallLogCallbackRecord>, DbError> {
            self.inner.find_call_log_for_callback(id).await
        }
        async fn update_call_log_status(
            &self,
            id: &str,
            st: &str,
            m: Option<&str>,
            c: Option<&str>,
        ) -> Result<(), DbError> {
            self.inner.update_call_log_status(id, st, m, c).await
        }
        async fn create_workspace_log(&self, r: &NewWorkspaceLog) -> Result<String, DbError> {
            self.inner.create_workspace_log(r).await
        }
        async fn find_user_contact(&self, id: &str) -> Result<Option<UserContactRecord>, DbError> {
            self.inner.find_user_contact(id).await
        }
        async fn list_user_push_devices(
            &self,
            id: &str,
        ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
            self.inner.list_user_push_devices(id).await
        }
        async fn find_incoming_call_policy(
            &self,
            id: &str,
        ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
            self.inner.find_incoming_call_policy(id).await
        }
        async fn is_phone_number_attached(&self, p: &str) -> Result<bool, DbError> {
            self.inner.is_phone_number_attached(p).await
        }
        async fn attach_policy_phone_number(
            &self,
            _: &AttachPolicyPhoneNumber<'_>,
        ) -> Result<String, DbError> {
            Err(DbError::Database("simulated insert failure".to_owned()))
        }
        async fn list_policy_phone_numbers(
            &self,
            id: &str,
        ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
            self.inner.list_policy_phone_numbers(id).await
        }
        async fn delete_policy_phone_number(&self, id: &str) -> Result<(), DbError> {
            self.inner.delete_policy_phone_number(id).await
        }
        async fn clear_legacy_policy_phone_number(&self, id: &str) -> Result<(), DbError> {
            self.inner.clear_legacy_policy_phone_number(id).await
        }
        async fn find_preview_incident(
            &self,
            p: &str,
            i: &str,
            props: &ou_db_pg::InteractionProps,
        ) -> Result<Option<PreviewIncidentRecord>, DbError> {
            self.inner.find_preview_incident(p, i, props).await
        }
        async fn list_preview_status_pages(
            &self,
            p: &str,
            m: &[String],
            s: &[String],
            e: &str,
            props: &ou_db_pg::InteractionProps,
        ) -> Result<PreviewStatusPagesResult, DbError> {
            self.inner
                .list_preview_status_pages(p, m, s, e, props)
                .await
        }
        fn pg_service(&self) -> Option<&Arc<PgService>> {
            self.inner.pg_service()
        }
        fn pg_pool(&self) -> Option<&PgPool> {
            self.inner.pg_pool()
        }
    }

    let rb_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        twilio_api_base_url_override: Some(tw_url),
        data_store: Some(Arc::new(FailAttachStore {
            inner: PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)),
        })),
        ..NotificationRouterState::default()
    };
    let rb_app = router(rb_state);
    let r_rb = post_json_with_headers(
        &rb_app,
        "/phone-number/purchase",
        &owner_refs,
        &json!({
            "phoneNumber": "+15559990001",
            "incomingCallPolicyId": policy_ok.to_string()
        }),
    )
    .await?;
    assert_unexplained(&r_rb)?;
    assert!(
        deleted_sids
            .lock()
            .iter()
            .any(|sid| sid.starts_with("PN_ROLLBACK_1")),
        "expected rollback release_number call to Twilio"
    );

    tw_handle.abort();
    Ok(())
}

// ============================================================================
// 4. subscriber_preview + pg_previews_and_events (monitors, keypad, telegram)
// ============================================================================

#[derive(Debug)]
struct FailingMailTransport;

#[async_trait]
impl MailTransport for FailingMailTransport {
    fn provider_name(&self) -> &'static str {
        "FailingTest"
    }
    async fn send_mail(&self, _: &EmailMessage) -> Result<Option<String>, EmailError> {
        Err(EmailError::Transport("smtp refused".to_owned()))
    }
}

#[derive(Debug)]
struct FailingMailTransports;

#[async_trait]
impl MailTransports for FailingMailTransports {
    async fn transport(
        &self,
        _: &EmailServer,
        _: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(FailingMailTransport))
    }

    fn server_sendgrid(&self, _: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(FailingMailTransport)
    }
}

#[derive(Debug)]
struct RecordingKeypadAnswers {
    acks: Mutex<Vec<Uuid>>,
    passes: Mutex<Vec<Uuid>>,
}

#[async_trait]
impl OnCallKeypadAnswers for RecordingKeypadAnswers {
    async fn acknowledge(&self, id: Uuid, _: &[&str], _: &str) -> Result<bool, DbError> {
        self.acks.lock().push(id);
        Ok(true)
    }
    async fn pass_on(&self, id: Uuid) -> Result<bool, DbError> {
        self.passes.lock().push(id);
        Ok(true)
    }
}

#[tokio::test]
async fn subscriber_preview_and_pg_previews_and_events_full_sweep() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_verified = Uuid::new_v4();
    let user_unverified = Uuid::new_v4();
    let user_no_email = Uuid::new_v4();
    let user_missing = Uuid::new_v4();
    insert_project(&pool, project_id, "Preview Proj", true, true).await?;
    insert_user(&pool, user_verified, "V", Some("v@example.test"), true).await?;
    insert_user(&pool, user_unverified, "U", Some("u@example.test"), false).await?;
    insert_user(&pool, user_no_email, "N", Some(""), false).await?;

    // Seed MonitorStatus, Monitor, StatusPage, StatusPageResource, IncidentState, IncidentSeverity,
    // and Incidents (private, hidden, no-monitors, visible).
    let monitor_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "projectId", "name", "slug", "color", "isOperationalState", "priority",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Operational', $3, '#0f0', TRUE, 1, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("ms-{}", monitor_status_id.simple()))
    .execute(&pool)
    .await?;

    let monitor_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'API Monitor', $3, 'API', $4, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("m-{}", monitor_id.simple()))
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;

    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "slug", "enableEmailSubscribers",
               "showIncidentsOnStatusPage", "isPublicStatusPage",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Main Status', $3, TRUE, TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .bind(format!("sp-{}", sp_id.simple()))
    .execute(&pool)
    .await?;

    let spr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "projectId", "statusPageId", "monitorId", "displayName", "order",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, 'API', 1, NOW(), NOW(), 1)"#,
    )
    .bind(spr_id)
    .bind(project_id)
    .bind(sp_id)
    .bind(monitor_id)
    .execute(&pool)
    .await?;

    let inc_state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" (
               "_id", "projectId", "name", "slug", "color", "isCreatedState", "order",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Investigating', $3, '#f00', TRUE, 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_state_id)
    .bind(project_id)
    .bind(format!("is-{}", inc_state_id.simple()))
    .execute(&pool)
    .await?;

    let inc_sev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" (
               "_id", "projectId", "name", "slug", "color", "order",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Critical', $3, '#f00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(inc_sev_id)
    .bind(project_id)
    .bind(format!("isev-{}", inc_sev_id.simple()))
    .execute(&pool)
    .await?;

    let inc_private = Uuid::new_v4();
    let inc_hidden = Uuid::new_v4();
    let inc_no_mon = Uuid::new_v4();
    let inc_visible = Uuid::new_v4();
    for (id, title, is_priv, is_vis, num) in [
        (inc_private, "Private Inc", true, true, 1),
        (inc_hidden, "Hidden Inc", false, false, 2),
        (inc_no_mon, "NoMon Inc", false, true, 3),
        (inc_visible, "Visible Inc", false, true, 4),
    ] {
        sqlx::query(
            r#"INSERT INTO "Incident" (
                   "_id", "projectId", "title", "description", "slug",
                   "currentIncidentStateId", "incidentSeverityId",
                   "isVisibleOnStatusPage", "isPrivate", "incidentNumber",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'Desc', $4, $5, $6, $7, $8, $9, NOW(), NOW(), 1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(title)
        .bind(format!("inc-{}", id.simple()))
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .bind(is_vis)
        .bind(is_priv)
        .bind(num)
        .execute(&pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_visible)
        .bind(monitor_id)
        .execute(&pool)
        .await?;

    let (resolver, hdr_sets) = build_auth_resolver(
        project_id,
        &[
            (user_verified, false, &["ProjectOwner"]),
            (user_unverified, false, &["ProjectOwner"]),
            (user_no_email, false, &["ProjectOwner"]),
            (user_missing, false, &["ProjectOwner"]),
        ],
    )?;
    let v_hdrs = hdr_sets[0].clone();
    let u_hdrs = hdr_sets[1].clone();
    let n_hdrs = hdr_sets[2].clone();
    let m_hdrs = hdr_sets[3].clone();
    let auth_dyn: Arc<dyn ou_base_api::AuthResolver> = resolver;
    fn as_refs(h: &[(String, String)]) -> Vec<(&str, &str)> {
        h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    let pg_store = Arc::new(PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)));
    // Exercise PgNotificationDataStore Debug + pool()/service() accessors!
    assert!(format!("{pg_store:?}").contains("PgNotificationDataStore"));
    assert!(!pg_store.pool().is_closed());
    let _ = pg_store.service();

    let state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        data_store: Some(Arc::clone(&pg_store) as Arc<dyn NotificationDataStore>),
        ..NotificationRouterState::default()
    };
    let app_no_mail = router(state);

    // 1. Validation errors on preview
    let long_title = "T".repeat(1_200);
    let long_text = "X".repeat(100_005);
    let mut too_many_cf = serde_json::Map::new();
    for i in 0..255 {
        too_many_cf.insert(format!("k{i}"), json!("v"));
    }
    for bad_body in [
        json!({ "event": "UnknownEvent" }),
        json!({ "event": "IncidentCreated" }),
        json!({ "event": "IncidentCreated", "incident": { "title": long_title } }),
        json!({ "event": "IncidentCreated", "incident": { "title": "ok", "description": long_text } }),
        json!({ "event": "IncidentCreated", "incident": { "title": "ok", "customFields": too_many_cf } }),
        json!({ "event": "IncidentPublicNoteCreated" }),
        json!({ "event": "IncidentPublicNoteCreated", "incidentId": "not-uuid", "note": "hi" }),
        json!({ "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": long_text }),
    ] {
        let r = post_json_with_headers(
            &app_no_mail,
            "/subscriber-notification-preview/preview",
            &as_refs(&v_hdrs),
            &bad_body,
        )
        .await?;
        assert_eq!(
            r.status,
            StatusCode::BAD_REQUEST,
            "expected 400 for {bad_body}"
        );
    }

    // 2. All nothingSentReason branches on IncidentCreated & IncidentPublicNoteCreated
    let r_priv_draft = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/preview",
        &as_refs(&v_hdrs),
        &json!({ "event": "IncidentCreated", "incident": { "isPrivate": true, "monitorIds": [monitor_id.to_string()] } }),
    )
    .await?;
    assert_eq!(r_priv_draft.json()?["nothingSentReason"], "PrivateIncident");

    let r_notify_off = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/preview",
        &as_refs(&v_hdrs),
        &json!({
            "event": "IncidentCreated",
            "incident": {
                "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": false,
                "monitorIds": [monitor_id.to_string()]
            }
        }),
    )
    .await?;
    assert_eq!(r_notify_off.json()?["nothingSentReason"], "NotifyOff");

    let r_not_found = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/preview",
        &as_refs(&v_hdrs),
        &json!({ "event": "IncidentPublicNoteCreated", "incidentId": Uuid::new_v4().to_string(), "note": "update" }),
    )
    .await?;
    assert_eq!(r_not_found.status, StatusCode::NOT_FOUND);

    for (inc_id, expected_reason) in [
        (inc_private, "PrivateIncident"),
        (inc_hidden, "HiddenFromStatusPages"),
        (inc_no_mon, "NoMonitors"),
    ] {
        let r = post_json_with_headers(
            &app_no_mail,
            "/subscriber-notification-preview/preview",
            &as_refs(&v_hdrs),
            &json!({ "event": "IncidentPublicNoteCreated", "incidentId": inc_id.to_string(), "note": "update" }),
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(r.json()?["nothingSentReason"], expected_reason);
    }

    // Visible incident with monitor linked via StatusPageResource -> returns preview page!
    let r_vis = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/preview",
        &as_refs(&v_hdrs),
        &json!({ "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "update" }),
    )
    .await?;
    assert_eq!(r_vis.status, StatusCode::OK);
    assert_eq!(
        r_vis.json()?["statusPages"].as_array().map(Vec::len),
        Some(1)
    );

    // NotificationsOff when status page disables subscriber notifications, and NoStatusPages when showIncidentsOnStatusPage = FALSE
    sqlx::query(
        r#"UPDATE "StatusPage" SET "sendSubscriberNotifications" = FALSE WHERE "_id" = $1"#,
    )
    .bind(sp_id)
    .execute(&pool)
    .await?;
    let r_off = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/preview",
        &as_refs(&v_hdrs),
        &json!({ "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "update" }),
    )
    .await?;
    assert_eq!(r_off.json()?["nothingSentReason"], "NotificationsOff");

    sqlx::query(r#"UPDATE "StatusPage" SET "showIncidentsOnStatusPage" = FALSE WHERE "_id" = $1"#)
        .bind(sp_id)
        .execute(&pool)
        .await?;
    let r_nosp = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/preview",
        &as_refs(&v_hdrs),
        &json!({ "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "update" }),
    )
    .await?;
    assert_eq!(r_nosp.json()?["nothingSentReason"], "NoStatusPages");

    // Re-enable for send-test coverage
    sqlx::query(
        r#"UPDATE "StatusPage" SET "sendSubscriberNotifications" = TRUE, "showIncidentsOnStatusPage" = TRUE WHERE "_id" = $1"#,
    )
    .bind(sp_id)
    .execute(&pool)
    .await?;

    // 3. send-test error paths: invalid statusPageId, bad request, user missing/no email/unverified, mail service not set up
    assert_eq!(
        post_json_with_headers(
            &app_no_mail,
            "/subscriber-notification-preview/send-test",
            &as_refs(&v_hdrs),
            &json!({ "statusPageId": "bad-uuid", "event": "IncidentCreated", "incident": { "title": "x" } })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app_no_mail,
            "/subscriber-notification-preview/send-test",
            &as_refs(&v_hdrs),
            &json!({ "statusPageId": sp_id.to_string(), "event": "BadEvent" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    for hdrs in [&m_hdrs, &n_hdrs, &u_hdrs] {
        let r = post_json_with_headers(
            &app_no_mail,
            "/subscriber-notification-preview/send-test",
            &as_refs(hdrs),
            &json!({ "statusPageId": sp_id.to_string(), "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "hi" }),
        )
        .await?;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }
    // Verified user, mail_service is None -> "The mail service is not set up."
    let r_no_mail = post_json_with_headers(
        &app_no_mail,
        "/subscriber-notification-preview/send-test",
        &as_refs(&v_hdrs),
        &json!({ "statusPageId": sp_id.to_string(), "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "hi" }),
    )
    .await?;
    assert_eq!(r_no_mail.status, StatusCode::BAD_REQUEST);
    assert!(r_no_mail.error()?.contains("mail service is not set up"));

    // Send-test when mail settings are incomplete (exception_code -> 400) AND when transport fails (unexplained -> 500)
    let email_store: Arc<dyn ou_notifications::email_store::EmailStore> =
        Arc::new(PgEmailStore::new(Arc::clone(&svc)));
    let bad_settings = ServerEmailSettings {
        email_server_type: Some("CustomSMTP".to_owned()),
        ..ServerEmailSettings::default()
    };
    let bad_env = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::CustomSmtp),
        settings: Some(bad_settings),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let bad_mail_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        data_store: Some(Arc::clone(&pg_store) as Arc<dyn NotificationDataStore>),
        mail_service: Some(Arc::new(MailService::new(
            Arc::clone(&email_store),
            Arc::new(FailingMailTransports),
            bad_env,
            EmailRenderSettings::default(),
            PUBLIC_BASE.to_owned(),
        ))),
        ..NotificationRouterState::default()
    };
    let bad_mail_app = router(bad_mail_state);
    let r_bad_mail = post_json_with_headers(
        &bad_mail_app,
        "/subscriber-notification-preview/send-test",
        &as_refs(&v_hdrs),
        &json!({ "statusPageId": sp_id.to_string(), "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "hi" }),
    )
    .await?;
    assert_eq!(r_bad_mail.status, StatusCode::BAD_REQUEST);

    let server_settings = ServerEmailSettings {
        email_server_type: Some("Sendgrid".to_owned()),
        sendgrid_api_key: Some("SG.test-key".to_owned()),
        sendgrid_from_email: Some("noreply@example.test".to_owned()),
        sendgrid_from_name: Some("OneUptime".to_owned()),
        ..ServerEmailSettings::default()
    };
    let env_reading = ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(server_settings),
        problems: Vec::new(),
        ignored: Vec::new(),
    };
    let fail_mail_service = Arc::new(MailService::new(
        email_store,
        Arc::new(FailingMailTransports),
        env_reading,
        EmailRenderSettings::default(),
        PUBLIC_BASE.to_owned(),
    ));
    let fail_mail_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        data_store: Some(Arc::clone(&pg_store) as Arc<dyn NotificationDataStore>),
        mail_service: Some(fail_mail_service),
        ..NotificationRouterState::default()
    };
    let fail_mail_app = router(fail_mail_state);
    let r_send_fail = post_json_with_headers(
        &fail_mail_app,
        "/subscriber-notification-preview/send-test",
        &as_refs(&v_hdrs),
        &json!({ "statusPageId": sp_id.to_string(), "event": "IncidentPublicNoteCreated", "incidentId": inc_visible.to_string(), "note": "hi" }),
    )
    .await?;
    assert_eq!(
        r_send_fail.status,
        StatusCode::INTERNAL_SERVER_ERROR,
        "unexpected body: {}",
        r_send_fail.text()
    );

    // 4. pg_previews_and_events: apply_on_call_keypad_digit SQL pass-on ("2"/"3") AND relay ("1"/"2"/"9")
    let ocp_id = Uuid::new_v4();
    let exec_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let user_log_id = Uuid::new_v4();
    let tl_pass_id = Uuid::new_v4();
    let tl_relay_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'OCP', $3, NOW(), NOW(), 1)"#,
    )
    .bind(ocp_id)
    .bind(project_id)
    .bind(format!("ocp-{}", ocp_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_id)
    .bind(project_id)
    .bind(ocp_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "projectId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(exec_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId",
               "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(user_log_id)
    .bind(project_id)
    .bind(user_verified)
    .bind(exec_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;
    for tl_id in [tl_pass_id, tl_relay_id] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" (
                   "_id", "projectId", "userId", "userNotificationLogId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "userNotificationEventType",
                   "status", "statusMessage", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $6, 'Incident Created', 'Sent', 'Sent', NOW(), NOW(), 1)"#,
        )
        .bind(tl_id)
        .bind(project_id)
        .bind(user_verified)
        .bind(user_log_id)
        .bind(exec_id)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;
    }

    // Invalid UUID and missing row return false
    assert!(!pg_store.apply_on_call_keypad_digit("not-uuid", "1").await?);
    assert!(
        !pg_store
            .apply_on_call_keypad_digit(&Uuid::new_v4().to_string(), "1")
            .await?
    );
    // Digit "9" returns false without changing status
    assert!(
        !pg_store
            .apply_on_call_keypad_digit(&tl_pass_id.to_string(), "9")
            .await?
    );
    // Digit "2" passes on in PG SQL path -> updates UserOnCallLog to 'Passed On'
    assert!(
        pg_store
            .apply_on_call_keypad_digit(&tl_pass_id.to_string(), "2")
            .await?
    );
    let ulog_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLog" WHERE "_id" = $1"#)
            .bind(user_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ulog_status, "Passed On");

    // With OnCallKeypadAnswersRelay wired -> delegates "1", "2"/"3", ignores "9"
    let recorder = Arc::new(RecordingKeypadAnswers {
        acks: Mutex::new(Vec::new()),
        passes: Mutex::new(Vec::new()),
    });
    let relay = OnCallKeypadAnswersRelay::default();
    assert!(relay.fill(Arc::clone(&recorder) as Arc<dyn OnCallKeypadAnswers>));
    let relay_store =
        PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)).with_keypad_answers(relay);
    assert!(
        relay_store
            .apply_on_call_keypad_digit(&tl_relay_id.to_string(), "1")
            .await?
    );
    assert!(
        relay_store
            .apply_on_call_keypad_digit(&tl_relay_id.to_string(), "3")
            .await?
    );
    assert!(
        !relay_store
            .apply_on_call_keypad_digit(&tl_relay_id.to_string(), "9")
            .await?
    );
    assert_eq!(recorder.acks.lock().as_slice(), &[tl_relay_id]);
    assert_eq!(recorder.passes.lock().as_slice(), &[tl_relay_id]);

    Ok(())
}

// ============================================================================
// 5. sms_call_handlers + messaging_handlers + email_handlers live PG/HTTP sweep
// ============================================================================

#[tokio::test]
async fn sms_call_telegram_and_email_handlers_live_pg_sweep() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let disabled_proj = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    insert_project(&pool, project_id, "SMS/TG Active", true, true).await?;
    insert_project(&pool, disabled_proj, "SMS/Call Off", false, false).await?;
    insert_user(&pool, user_id, "Admin", Some("admin@example.test"), true).await?;

    // Mock servers: alt provider (can fail), Twilio (can fail), Telegram (can fail setWebhook/sendMessage).
    let alt_fail = Arc::new(AtomicBool::new(false));
    let alt_app = Router::new().fallback(any({
        let alt_fail = Arc::clone(&alt_fail);
        move || {
            let alt_fail = Arc::clone(&alt_fail);
            async move {
                if alt_fail.load(Ordering::SeqCst) {
                    (StatusCode::BAD_GATEWAY, "alt provider failed").into_response()
                } else {
                    (StatusCode::OK, Json(json!({ "id": "alt-ok-1" }))).into_response()
                }
            }
        }
    }));
    let (alt_url, alt_handle) = spawn_axum(alt_app).await?;

    let tw_fail = Arc::new(AtomicBool::new(false));
    let tw_app = Router::new().fallback(any({
        let tw_fail = Arc::clone(&tw_fail);
        move || {
            let tw_fail = Arc::clone(&tw_fail);
            async move {
                if tw_fail.load(Ordering::SeqCst) {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "code": 21211, "message": "Invalid To number" })),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::CREATED,
                        Json(json!({ "sid": "SM_GLB_1", "status": "queued" })),
                    )
                        .into_response()
                }
            }
        }
    }));
    let (tw_url, tw_handle) = spawn_axum(tw_app).await?;

    let tg_fail_webhook = Arc::new(AtomicBool::new(false));
    let tg_fail_send = Arc::new(AtomicBool::new(false));
    let tg_fail_me = Arc::new(AtomicBool::new(false));
    let tg_app = Router::new()
        .route(
            "/bot{tok}/getMe",
            any({
                let fail_me = Arc::clone(&tg_fail_me);
                move || {
                    let fail_me = Arc::clone(&fail_me);
                    async move {
                        if fail_me.load(Ordering::SeqCst) {
                            (
                                StatusCode::UNAUTHORIZED,
                                Json(json!({ "ok": false, "description": "Unauthorized" })),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({
                                    "ok": true,
                                    "result": { "id": 1, "is_bot": true, "first_name": "OU", "username": "ou_test_bot" }
                                })),
                            )
                                .into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/bot{tok}/setWebhook",
            any({
                let fail_wh = Arc::clone(&tg_fail_webhook);
                move || {
                    let fail_wh = Arc::clone(&fail_wh);
                    async move {
                        if fail_wh.load(Ordering::SeqCst) {
                            (
                                StatusCode::BAD_REQUEST,
                                Json(json!({ "ok": false, "description": "Bad webhook URL" })),
                            )
                                .into_response()
                        } else {
                            (StatusCode::OK, Json(json!({ "ok": true, "result": true }))).into_response()
                        }
                    }
                }
            }),
        )
        .route(
            "/bot{tok}/deleteWebhook",
            any(|| async { (StatusCode::OK, Json(json!({ "ok": true, "result": true }))) }),
        )
        .route(
            "/bot{tok}/getWebhookInfo",
            any(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "ok": true, "result": { "url": "", "pending_update_count": 0 } })),
                )
            }),
        )
        .route(
            "/bot{tok}/sendMessage",
            any({
                let fail_send = Arc::clone(&tg_fail_send);
                move || {
                    let fail_send = Arc::clone(&fail_send);
                    async move {
                        if fail_send.load(Ordering::SeqCst) {
                            (
                                StatusCode::FORBIDDEN,
                                Json(json!({ "ok": false, "description": "bot was blocked by the user" })),
                            )
                                .into_response()
                        } else {
                            (
                                StatusCode::OK,
                                Json(json!({ "ok": true, "result": { "message_id": 42 } })),
                            )
                                .into_response()
                        }
                    }
                }
            }),
        );
    let (tg_url, tg_handle) = spawn_axum(tg_app).await?;

    // Seed GlobalConfig with Twilio creds and SNS allowed topic ARNs!
    let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "amazonSesEventTopicArns", "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'AC_GLOBAL', 'tok_global', '+15550000100', 'arn:aws:sns:us-east-1:123456789012:ses-topic', NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "twilioAccountSID" = EXCLUDED."twilioAccountSID",
               "twilioAuthToken" = EXCLUDED."twilioAuthToken",
               "twilioPrimaryPhoneNumber" = EXCLUDED."twilioPrimaryPhoneNumber",
               "amazonSesEventTopicArns" = EXCLUDED."amazonSesEventTopicArns""#,
    )
    .bind(gc_uuid)
    .execute(&pool)
    .await?;

    let (resolver, hdr_sets) =
        build_auth_resolver(project_id, &[(user_id, true, &["ProjectOwner"])])?;
    let ma_hdrs = &hdr_sets[0];
    let ma_refs: Vec<(&str, &str)> = ma_hdrs
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let auth_dyn: Arc<dyn ou_base_api::AuthResolver> = resolver;
    let sessions = Arc::new(AuthResolverSessions::new(Arc::clone(&auth_dyn)));

    let state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        twilio_api_base_url_override: Some(tw_url),
        telegram_client: Some(Arc::new(TelegramClient::new(tg_url.clone()))),
        alternative_dispatcher: Arc::new(
            AlternativeTelephonyDispatcher::new().with_ssrf_policy(localhost_ssrf_policy()),
        ),
        data_store: Some(Arc::new(PgNotificationDataStore::new(
            pool.clone(),
            Arc::clone(&svc),
        ))),
        project_sends: Some(Arc::new(ProjectSendChecks::new(
            pool.clone(),
            Arc::new(PgEmailStore::new(Arc::clone(&svc))),
            false,
            Default::default(),
        ))),
        ..NotificationRouterState::default()
    };
    let app = router(state);

    // --- SMS & Call handlers ---
    // 1. Missing message -> 400
    assert_eq!(
        post_json(&app, "/sms/send", &json!({ "to": "+15551234567" }))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    // 2. Alternative provider held by project (enableSmsNotifications=false, enableCallNotifications=false)
    let custom_gw = json!({
        "providerType": "Gateway",
        "providerConfig": { "url": format!("{alt_url}/gw"), "fromNumber": "+15550000200" },
        "providerSecrets": { "secret": "s1" }
    });
    let r_sms_held = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15551234567",
            "message": "held sms",
            "projectId": disabled_proj.to_string(),
            "failIfNotSent": true,
            "customProviderConfig": custom_gw
        }),
    )
    .await?;
    assert_eq!(r_sms_held.status, StatusCode::BAD_REQUEST);
    let r_call_held = post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15551234567",
            "projectId": disabled_proj.to_string(),
            "failIfNotSent": true,
            "callRequest": { "data": [{ "sayMessage": "held call" }] },
            "customProviderConfig": custom_gw
        }),
    )
    .await?;
    // A4-T3-15: `call_held` honors `failIfNotSent: true` (400 BadDataException) and stays quiet (200) when omitted/false.
    assert_eq!(r_call_held.status, StatusCode::BAD_REQUEST);
    let r_call_held_quiet = post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15551234567",
            "projectId": disabled_proj.to_string(),
            "failIfNotSent": false,
            "callRequest": { "data": [{ "sayMessage": "held call quiet" }] },
            "customProviderConfig": custom_gw
        }),
    )
    .await?;
    assert_eq!(r_call_held_quiet.status, StatusCode::OK);
    let held_calls: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "CallLog" WHERE "projectId" = $1"#)
            .bind(disabled_proj)
            .fetch_one(&pool)
            .await?;
    assert_eq!(held_calls, 2);

    // 3. Alt provider without projectId uses explicit statusCallbackUrl; and with projectId + failure logs "Error"
    assert_eq!(
        post_json(
            &app,
            "/sms/send",
            &json!({
                "to": "+15551234567",
                "message": "alt no proj",
                "statusCallbackUrl": "https://oneuptime.test/cb",
                "customProviderConfig": custom_gw
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json(
            &app,
            "/call/make-call",
            &json!({
                "to": "+15551234567",
                "statusCallbackUrl": "https://oneuptime.test/cb",
                "callRequest": { "data": [{ "sayMessage": "hello" }, { "gather": { "actionUrl": "https://oneuptime.test/gather", "numDigits": 1 } }] },
                "customProviderConfig": custom_gw
            })
        )
        .await?
        .status,
        StatusCode::OK
    );

    alt_fail.store(true, Ordering::SeqCst);
    assert!(post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15551234567",
            "message": "alt fail",
            "projectId": project_id.to_string(),
            "customProviderConfig": custom_gw
        })
    )
    .await?
    .status
    .is_server_error());
    assert!(post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15551234567",
            "projectId": project_id.to_string(),
            "callRequest": { "data": [{ "sayMessage": "alt call fail" }] },
            "customProviderConfig": custom_gw
        })
    )
    .await?
    .status
    .is_server_error());
    alt_fail.store(false, Ordering::SeqCst);

    // 4. GlobalConfig Twilio fallback (no state.twilio_client) + Twilio failure updating SmsLog/CallLog to Error!
    assert_eq!(
        post_json(
            &app,
            "/sms/send",
            &json!({ "to": "+15551234567", "message": "global tw sms", "projectId": project_id.to_string() })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json(
            &app,
            "/call/make-call",
            &json!({
                "to": "+15551234567",
                "projectId": project_id.to_string(),
                "callRequest": { "data": [{ "sayMessage": "global tw call" }] }
            })
        )
        .await?
        .status,
        StatusCode::OK
    );
    tw_fail.store(true, Ordering::SeqCst);
    assert_eq!(
        post_json(
            &app,
            "/sms/send",
            &json!({ "to": "+15551234567", "message": "tw fail sms", "projectId": project_id.to_string() })
        )
        .await?
        .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert_eq!(
        post_json(
            &app,
            "/call/make-call",
            &json!({
                "to": "+15551234567",
                "projectId": project_id.to_string(),
                "callRequest": { "data": [{ "sayMessage": "tw fail call" }] }
            })
        )
        .await?
        .status,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    tw_fail.store(false, Ordering::SeqCst);

    // 5. Query-string gather-input (`/call/gather-input?itemId=...`)
    let gather_req = Request::builder()
        .method("POST")
        .uri(format!("/call/gather-input?itemId={}", Uuid::new_v4()))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("Digits=1"))?;
    let r_gather = send(&app, gather_req).await?;
    assert_eq!(r_gather.status, StatusCode::FORBIDDEN);

    // --- Telegram admin endpoints ---
    // Connect: missing token, invalid token
    assert_eq!(
        post_json_with_headers(&app, "/telegram/connect", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    tg_fail_me.store(true, Ordering::SeqCst);
    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/connect",
            &ma_refs,
            &json!({ "botToken": "123:bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    tg_fail_me.store(false, Ordering::SeqCst);

    // Verify-bot, register-webhook, webhook-info, test BEFORE connecting -> "not configured" / "Connect a Telegram bot"
    assert_eq!(
        post_json_with_headers(&app, "/telegram/verify-bot", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/telegram/register-webhook", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/telegram/webhook-info", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(&app, "/telegram/test", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/test",
            &ma_refs,
            &json!({ "toChatId": "12345" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Connect bot -> register webhook fails -> rolls back GlobalConfig!
    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/connect",
            &ma_refs,
            &json!({ "botToken": "123456:ABCDEF_valid" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    tg_fail_webhook.store(true, Ordering::SeqCst);
    let r_wh_fail =
        post_json_with_headers(&app, "/telegram/register-webhook", &ma_refs, &json!({})).await?;
    assert_eq!(r_wh_fail.status, StatusCode::BAD_REQUEST);
    tg_fail_webhook.store(false, Ordering::SeqCst);

    // Register webhook succeeds, then re-registering without rotateSecret reuses existing valid secret,
    // and re-connecting without explicit enablePolling preserves webhook mode (`pollForUpdates: false`)!
    assert_eq!(
        post_json_with_headers(&app, "/telegram/register-webhook", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/register-webhook",
            &ma_refs,
            &json!({ "rotateSecret": false })
        )
        .await?
        .status,
        StatusCode::OK
    );
    let r_reconn = post_json_with_headers(
        &app,
        "/telegram/connect",
        &ma_refs,
        &json!({ "botToken": "123456:ABCDEF_valid" }),
    )
    .await?;
    assert_eq!(r_reconn.status, StatusCode::OK);
    assert_eq!(r_reconn.json()?["pollForUpdates"], false);

    // Telegram test send fails -> records server sending health failure
    tg_fail_send.store(true, Ordering::SeqCst);
    let r_tg_fail = post_json_with_headers(
        &app,
        "/telegram/test",
        &ma_refs,
        &json!({ "toChatId": "99999" }),
    )
    .await?;
    assert!(r_tg_fail.status.is_client_error() || r_tg_fail.status.is_server_error());
    tg_fail_send.store(false, Ordering::SeqCst);

    // Verify `state.telegram_bot_token` fallback when GlobalConfig has no bot token
    sqlx::query(r#"UPDATE "GlobalConfig" SET "telegramBotToken" = NULL WHERE "_id" = $1"#)
        .bind(gc_uuid)
        .execute(&pool)
        .await?;
    let tg_fb_state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        telegram_bot_token: Some("999999:FALLBACK_TOK".to_owned()),
        telegram_client: Some(Arc::new(TelegramClient::new(tg_url))),
        data_store: Some(Arc::new(PgNotificationDataStore::new(
            pool.clone(),
            Arc::clone(&svc),
        ))),
        ..NotificationRouterState::default()
    };
    let tg_fb_app = router(tg_fb_state);
    assert_eq!(
        post_json_with_headers(&tg_fb_app, "/telegram/verify-bot", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(&tg_fb_app, "/telegram/webhook-info", &ma_refs, &json!({}))
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &tg_fb_app,
            "/telegram/test",
            &ma_refs,
            &json!({ "toChatId": "77777" })
        )
        .await?
        .status,
        StatusCode::OK
    );

    // Verify GlobalConfig `emailEventSnsTopicArns` merged into /email/events/amazon-ses
    // (returns 401 for unsigned body instead of 403 "nothing is saved", proving DB ARN merged!).
    let r_ses = post_json(
        &app,
        "/email/events/amazon-ses",
        &json!({ "Type": "Notification" }),
    )
    .await?;
    assert_eq!(r_ses.status, StatusCode::UNAUTHORIZED);

    // Verify SmsLog and CallLog Error rows were persisted
    let err_sms: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SmsLog" WHERE "projectId" = $1 AND "status" = 'Error'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(err_sms >= 2);
    let err_call: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CallLog" WHERE "projectId" = $1 AND "status" = 'Error'"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert!(err_call >= 2);

    alt_handle.abort();
    tw_handle.abort();
    tg_handle.abort();
    Ok(())
}

#[tokio::test]
async fn a4_t3_15_and_16_server_gateway_atomic_cas_timeline_and_plivo_test_answer_url() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    let on_call_log_id = Uuid::new_v4();
    let policy_id = Uuid::new_v4();
    let sms_timeline_id = Uuid::new_v4();
    let call_timeline_id = Uuid::new_v4();
    let held_timeline_id = Uuid::new_v4();

    let (resolver, hdr_sets) =
        build_auth_resolver(project_id, &[(user_id, false, &["ProjectOwner"])])?;
    let admin_refs: Vec<(&str, &str)> = hdr_sets[0]
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let auth_dyn: Arc<dyn ou_base_api::AuthResolver> = resolver;
    let sessions = Arc::new(AuthResolverSessions::new(Arc::clone(&auth_dyn)));

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'WaveA User', $3, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(format!("a4t315-{}@example.com", user_id.simple()))
    .bind(format!("u-a4t315-{}", user_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Project" (
               "_id", "name", "slug",
               "enableSmsNotifications", "enableCallNotifications",
               "smsOrCallCurrentBalanceInUSDCents",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'A4T315 Proj', $2, TRUE, TRUE, 5000, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("a4t315-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Policy A4T315', $3, NOW(), NOW(), 1)"#,
    )
    .bind(policy_id)
    .bind(project_id)
    .bind(format!("pol-{}", policy_id.simple()))
    .execute(&pool)
    .await?;

    let exec_log_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
               "_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage",
               "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, 'Executing', 'running', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_log_id)
    .bind(project_id)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" (
               "_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId",
               "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, 'Executing', 'running', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog" (
               "_id", "projectId", "userId", "onCallDutyPolicyId",
               "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
               "userNotificationEventType", "status", "statusMessage", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, $5, $6, 'Incident Created', 'Executing', 'running', NOW(), NOW(), 1)"#,
    )
    .bind(on_call_log_id)
    .bind(project_id)
    .bind(user_id)
    .bind(policy_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;

    for tid in [sms_timeline_id, call_timeline_id, held_timeline_id] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline" (
                   "_id", "projectId", "userId", "userNotificationLogId",
                   "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                   "userNotificationEventType", "status", "statusMessage",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, $5, $6, 'Incident Created', 'Sending', 'sending', NOW(), NOW(), 1)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(user_id)
        .bind(on_call_log_id)
        .bind(exec_log_id)
        .bind(exec_tl_id)
        .execute(&pool)
        .await?;
    }

    // Capture incoming Gateway and Plivo HTTP payloads.
    let captured: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_ref = Arc::clone(&captured);
    let mock_app = Router::new().fallback(any(move |req: Request<Body>| {
        let captured_ref = Arc::clone(&captured_ref);
        async move {
            let path = req.uri().path().to_owned();
            let bytes = axum::body::to_bytes(req.into_body(), 1024 * 1024)
                .await
                .unwrap_or_default();
            let payload: Value = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
            captured_ref.lock().push((path.clone(), payload));
            if path.contains("/Call/") {
                (
                    StatusCode::CREATED,
                    Json(json!({ "request_uuid": "plivo-req-1" })),
                )
                    .into_response()
            } else {
                (StatusCode::OK, Json(json!({ "id": "gw-ext-1" }))).into_response()
            }
        }
    }));
    let (mock_url, mock_handle) = spawn_axum(mock_app).await?;

    // Seed GlobalConfig with a server-level Call & SMS Gateway (A4-T3-15).
    let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'srv-gw-secret', NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "callAndSmsGatewayUrl" = EXCLUDED."callAndSmsGatewayUrl",
               "callAndSmsGatewaySecret" = EXCLUDED."callAndSmsGatewaySecret",
               "twilioAccountSID" = NULL,
               "twilioAuthToken" = NULL"#,
    )
    .bind(gc_uuid)
    .bind(format!("{mock_url}/srv-gw"))
    .execute(&pool)
    .await?;

    let store = Arc::new(PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)));
    let state = NotificationRouterState {
        auth_resolver: Some(Arc::clone(&auth_dyn)),
        request_sessions: Some(
            Arc::clone(&sessions) as Arc<dyn ou_notifications::router::RequestSessions>
        ),
        twilio_public_base_url: "https://oneuptime.test".to_owned(),
        alternative_dispatcher: Arc::new(
            AlternativeTelephonyDispatcher::new().with_ssrf_policy(localhost_ssrf_policy()),
        ),
        data_store: Some(Arc::clone(&store) as Arc<dyn NotificationDataStore>),
        project_sends: Some(Arc::new(ProjectSendChecks::new(
            pool.clone(),
            Arc::new(PgEmailStore::new(Arc::clone(&svc))),
            false,
            Default::default(),
        ))),
        ..NotificationRouterState::default()
    };
    let app = router(state);

    // 1. Server-level Gateway dispatch on /sms/send & /call/make-call + UserOnCallLogTimeline updates.
    let r_sms = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15551234567",
            "message": "server gateway sms",
            "projectId": project_id.to_string(),
            "userOnCallLogTimelineId": sms_timeline_id.to_string()
        }),
    )
    .await?;
    assert_eq!(r_sms.status, StatusCode::OK, "sms: {}", r_sms.text());

    let r_call = post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15551234567",
            "projectId": project_id.to_string(),
            "userOnCallLogTimelineId": call_timeline_id.to_string(),
            "callRequest": { "data": [{ "sayMessage": "server gateway call" }] }
        }),
    )
    .await?;
    assert_eq!(r_call.status, StatusCode::OK, "call: {}", r_call.text());

    // Confirm both UserOnCallLogTimeline rows moved from Sending -> Sent.
    let sms_tl_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(sms_timeline_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sms_tl_status, "Sent");
    let call_tl_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(call_timeline_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(call_tl_status, "Sent");

    // Confirm server gateway received Call & SMS Gateway v1 payload with `id`, `event: "call"`,
    // and `statusCallbackUrl` on the call request.
    {
        let reqs = captured.lock();
        let gw_call = reqs.iter().find(|(p, body)| {
            p.ends_with("/srv-gw")
                && body.get("event").and_then(Value::as_str) == Some("call")
                && body.get("id").is_some()
        });
        assert!(
            gw_call.is_some(),
            "server gateway should receive CallAndSmsGateway v1 call payload: {:?}",
            *reqs
        );
        if let Some((_, body)) = gw_call {
            assert!(
                body.get("statusCallbackUrl")
                    .and_then(Value::as_str)
                    .is_some_and(
                        |u| u.contains("/notification/call-and-sms-gateway/status-callback/call/")
                    ),
                "gateway call payload should include statusCallbackUrl: {body}"
            );
        }
    }

    // 2. Atomic SmsLog CAS: callback advancing Sending -> Delivered prevents regression to Sent, while cost still persists.
    let sms_log_id = store
        .create_sms_log(&NewSmsLog {
            project_id: Some(project_id.to_string()),
            to_number: "+15551234567".to_owned(),
            from_number: Some("+15550000001".to_owned()),
            sms_text: "cas test".to_owned(),
            status: "Sending".to_owned(),
            status_message: None,
            provider_type: Some("Gateway".to_owned()),
            status_callback_token: Some("tok-cas".to_owned()),
            ..NewSmsLog::default()
        })
        .await?;
    assert!(
        store
            .move_sms_log_status(&sms_log_id, Some("Sending"), "Delivered", Some("ok"), None)
            .await?
    );
    // Late post-send update from Sending -> Sent must NOT regress Delivered!
    assert!(
        !store
            .move_sms_log_status(&sms_log_id, Some("Sending"), "Sent", Some("late"), None)
            .await?
    );
    store.set_sms_log_cost(&sms_log_id, 15).await?;
    let (final_sms_status, final_sms_cost): (String, Option<i32>) =
        sqlx::query_as(r#"SELECT "status", "smsCostInUSDCents" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(Uuid::try_parse(&sms_log_id)?)
            .fetch_one(&pool)
            .await?;
    assert_eq!(final_sms_status, "Delivered");
    assert_eq!(final_sms_cost, Some(15));

    // 3. A4-T3-16: POST /call/test with Plivo sets `answer_url` pointing to `/notification/call/plivo-answer/{log_id}/{token}`.
    let plivo_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "providerConfig", "providerSecrets",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Plivo Test', $3, 'Plivo', 'Calls and SMS', $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(plivo_cfg_id)
    .bind(project_id)
    .bind(format!("plivo-test-{}", plivo_cfg_id.simple()))
    .bind(json!({ "authId": "MA123456", "fromNumber": "+15550000088", "baseUrl": mock_url }))
    .bind(json!({ "authToken": "PTOK123" }).to_string())
    .execute(&pool)
    .await?;

    let r_plivo_test = post_json_with_headers(
        &app,
        "/call/test",
        &admin_refs,
        &json!({ "callSMSConfigId": plivo_cfg_id.to_string(), "toPhone": "+15551234567" }),
    )
    .await?;
    assert_eq!(
        r_plivo_test.status,
        StatusCode::OK,
        "Plivo /call/test should succeed with generated answer_url: {}",
        r_plivo_test.text()
    );
    {
        let reqs = captured.lock();
        let plivo_req = reqs
            .iter()
            .find(|(p, _)| p.contains("/v1/Account/MA123456/Call/"));
        assert!(
            plivo_req.is_some(),
            "expected Plivo /Call/ request: {:?}",
            *reqs
        );
        if let Some((_, body)) = plivo_req {
            let answer_url = body.get("answer_url").and_then(Value::as_str).unwrap_or("");
            assert!(
                answer_url.starts_with("https://oneuptime.test/notification/call/plivo-answer/"),
                "Plivo /call/test must populate answer_url: {body}"
            );
        }
    }

    // Restore GlobalConfig gateway columns so other tests sharing PG are unaffected.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "callAndSmsGatewayUrl" = NULL, "callAndSmsGatewaySecret" = NULL
           WHERE "_id" = $1"#,
    )
    .bind(gc_uuid)
    .execute(&pool)
    .await?;

    mock_handle.abort();
    Ok(())
}
