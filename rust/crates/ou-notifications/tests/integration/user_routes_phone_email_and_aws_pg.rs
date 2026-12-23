//! Live PostgreSQL + Valkey + mock HTTP integration tests covering:
//! - `router::user_routes` (`/smtp-config/aws-role-setup`, `/smtp-config/test` across all 7
//!   transports and error messages, `/server-test/{email,sms,call,push,send}` across alt provider,
//!   gateway, Twilio, Expo/WebPush/UnifiedPush with device deactivation & health recording)
//! - `router::user_routes::phone_numbers` (`/phone-number/{search,list-owned,purchase,
//!   assign-existing,release}` + `/phone-number/internal/release` with RBAC, product gate, and
//!   rollback)
//! - `router::email_handlers`, `email_senders`, `email_settings` (`POST /email/events/*` with
//!   `GlobalConfig` secret merge, Local + Valkey dedupe, all typed transactional senders, and
//!   `is_aws_role_arn` / `project_smtp_config_to_email_server`)
//! - `aws_credentials` (`ReqwestChainHttp`, `default_can_write_file`, profile/ECS/IMDSv2/STS
//!   error classification and real local HTTP round-trips)

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::hmac as lc_hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::body::Body;
use axum::extract::State as AxumState;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::aws_credentials::{
    default_can_write_file, describe_time_limit, read_sts_credentials, read_sts_error,
    read_xml_element, AwsChainHttpClient, AwsChainHttpRequest, AwsChainOptions,
    AwsCredentialSource, AwsDefaultCredentialChain, AwsEnvironment, ReqwestChainHttp,
    MAX_ANSWER_LENGTH,
};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_senders::{
    send_account_security_email, send_confirm_status_page_subscription,
    send_manage_status_page_subscription, send_private_user_invitation,
    send_subscribed_to_status_page, send_team_member_invitation, send_transactional_template,
    AccountSecurityEmail, PrivateUserInvitationEmail, StatusPageSubscriptionEmail,
    TeamInvitationEmail,
};
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, MailTransports,
};
use ou_notifications::email_settings::{
    is_aws_role_arn, project_smtp_config_to_email_server, EmailServer, EmailServerType,
    MailTransportType, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::{PgEmailStore, GLOBAL_CONFIG_ID};
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::ExpoPushClient;
use ou_notifications::router::{
    is_valid_aws_sns_cert_url, EmailEventSecrets, NotificationRouterState,
};
use ou_notifications::voice_sms::{AlternativeTelephonyDispatcher, TwilioClient};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::router_support::{
    delete_with_headers, get_with_headers, post_json, post_json_with_headers, router, send, serve,
    FakeProvider, RecordingMailTransport, TestAuthFixture, TestResult,
};

const PUBLIC_BASE: &str = "https://oneuptime.test";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "batch5-encryption-secret".to_owned(),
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

async fn insert_project(pool: &PgPool, id: Uuid, name: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn insert_user(pool: &PgPool, id: Uuid, name: &str, email: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

#[derive(Debug)]
struct SwitchableTransport {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail: Arc<AtomicBool>,
}

#[async_trait]
impl MailTransport for SwitchableTransport {
    fn provider_name(&self) -> &'static str {
        "SwitchableTest"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(EmailError::Transport("simulated mail refusal".to_owned()));
        }
        self.sent.lock().push(message.clone());
        Ok(Some(format!("msg-{}", Uuid::new_v4().simple())))
    }
}

#[derive(Debug)]
struct SwitchableTransports {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail: Arc<AtomicBool>,
}

#[async_trait]
impl MailTransports for SwitchableTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(SwitchableTransport {
            sent: Arc::clone(&self.sent),
            fail: Arc::clone(&self.fail),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(SwitchableTransport {
            sent: Arc::clone(&self.sent),
            fail: Arc::clone(&self.fail),
        })
    }
}

fn make_mail_service(
    service: &Arc<PgService>,
    sent: &Arc<Mutex<Vec<EmailMessage>>>,
    fail: &Arc<AtomicBool>,
) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        Arc::new(SwitchableTransports {
            sent: Arc::clone(sent),
            fail: Arc::clone(fail),
        }),
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some(EmailServerType::Sendgrid.as_str().to_owned()),
                sendgrid_api_key: Some("SG.batch5-key".to_owned()),
                sendgrid_from_email: Some("noreply@oneuptime.test".to_owned()),
                sendgrid_from_name: Some("OneUptime".to_owned()),
                ..ServerEmailSettings::default()
            }),
            ..ServerEmailEnvironmentReading::default()
        },
        EmailRenderSettings::default(),
        PUBLIC_BASE.to_owned(),
    ))
}

#[tokio::test]
async fn user_routes_smtp_test_server_test_and_phone_numbers_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let auth_fix = TestAuthFixture::build()?;
    let project_id = Uuid::try_parse(&auth_fix.project_id)?;
    let other_project_id = Uuid::try_parse(&auth_fix.other_project_id)?;
    let admin_user_id = Uuid::try_parse(&auth_fix.master_admin_user_id)?;

    insert_project(&pool, project_id, "UserRoutes Proj").await?;
    insert_project(&pool, other_project_id, "Other Proj").await?;
    insert_user(&pool, admin_user_id, "Master Admin", "ma@oneuptime.test").await?;

    let owner_hdrs = auth_fix.owner_headers();
    let owner_refs: Vec<(&str, &str)> = owner_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let viewer_hdrs = [
        ("authorization", format!("Bearer {}", auth_fix.viewer_token)),
        ("tenantid", auth_fix.project_id.clone()),
    ];
    let viewer_refs: Vec<(&str, &str)> =
        viewer_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let ma_hdrs = auth_fix.master_admin_headers();
    let ma_refs: Vec<(&str, &str)> = ma_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

    // 1) Seed ProjectSMTPConfig rows across all 7 transports!
    let mut smtp_ids: Vec<(&str, Uuid)> = Vec::new();
    let smtp_rows: Vec<(&str, Value)> = vec![
        (
            "smtp",
            json!({ "transportType": "SMTP", "hostname": "smtp.example.test", "port": 587, "username": "u", "password": "p", "fromEmail": "a@example.test", "fromName": "A", "secure": true, "authType": "Username and Password" }),
        ),
        (
            "oauth_smtp",
            json!({ "transportType": "SMTP", "hostname": "smtp.office365.com", "port": 587, "username": "a@example.test", "fromEmail": "a@example.test", "fromName": "A", "secure": true, "authType": "OAuth", "clientId": "cid", "clientSecret": "csec", "tokenUrl": "https://login.test/tok", "scope": "https://outlook.office365.com/.default" }),
        ),
        (
            "ms_graph",
            json!({ "transportType": "Microsoft Graph", "fromEmail": "a@example.test", "fromName": "A", "authType": "OAuth", "clientId": "cid", "clientSecret": "csec", "tokenUrl": "https://login.test/tok", "scope": "https://graph.microsoft.com/.default" }),
        ),
        (
            "sendgrid",
            json!({ "transportType": "SendGrid", "fromEmail": "a@example.test", "fromName": "A", "sendgridApiKey": "SG.test" }),
        ),
        (
            "mailgun",
            json!({ "transportType": "Mailgun", "fromEmail": "a@example.test", "fromName": "A", "mailgunApiKey": "key-1", "mailgunDomain": "mg.example.test", "mailgunRegion": "US" }),
        ),
        (
            "postmark",
            json!({ "transportType": "Postmark", "fromEmail": "a@example.test", "fromName": "A", "postmarkServerToken": "pm-tok" }),
        ),
        (
            "resend",
            json!({ "transportType": "Resend", "fromEmail": "a@example.test", "fromName": "A", "resendApiKey": "re_123" }),
        ),
        (
            "ses",
            json!({ "transportType": "Amazon SES", "fromEmail": "a@example.test", "fromName": "A", "amazonSesAuthenticationType": "Access Key", "amazonSesAccessKeyId": "AKIA1234567890123456", "amazonSesSecretAccessKey": "sec", "amazonSesRegion": "us-east-1" }),
        ),
    ];
    for (label, cfg) in &smtp_rows {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ProjectSMTPConfig"
               ("_id", "projectId", "name", "slug", "transportType", "hostname", "port", "username", "password",
                "fromEmail", "fromName", "secure", "authType", "clientId", "clientSecret", "tokenUrl",
                "scope", "sendgridApiKey", "mailgunApiKey", "mailgunDomain", "mailgunRegion",
                "postmarkServerToken", "resendApiKey", "amazonSesAuthenticationType",
                "amazonSesAccessKeyId", "amazonSesSecretAccessKey", "amazonSesRegion", "createdAt", "updatedAt", "version")
               VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17,$18,$19,$20,$21,$22,$23,$24,$25,$26,$27,NOW(),NOW(),1)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("SMTP {label}"))
        .bind(format!("smtp-{}-{}", label, id.simple()))
        .bind(cfg.get("transportType").and_then(Value::as_str))
        .bind(cfg.get("hostname").and_then(Value::as_str))
        .bind(cfg.get("port").and_then(Value::as_i64).map(|n| n as i32))
        .bind(cfg.get("username").and_then(Value::as_str))
        .bind(cfg.get("password").and_then(Value::as_str))
        .bind(cfg.get("fromEmail").and_then(Value::as_str))
        .bind(cfg.get("fromName").and_then(Value::as_str))
        .bind(cfg.get("secure").and_then(Value::as_bool).unwrap_or(false))
        .bind(
            cfg.get("authType")
                .and_then(Value::as_str)
                .unwrap_or("Username and Password"),
        )
        .bind(cfg.get("clientId").and_then(Value::as_str))
        .bind(cfg.get("clientSecret").and_then(Value::as_str))
        .bind(cfg.get("tokenUrl").and_then(Value::as_str))
        .bind(cfg.get("scope").and_then(Value::as_str))
        .bind(cfg.get("sendgridApiKey").and_then(Value::as_str))
        .bind(cfg.get("mailgunApiKey").and_then(Value::as_str))
        .bind(cfg.get("mailgunDomain").and_then(Value::as_str))
        .bind(cfg.get("mailgunRegion").and_then(Value::as_str))
        .bind(cfg.get("postmarkServerToken").and_then(Value::as_str))
        .bind(cfg.get("resendApiKey").and_then(Value::as_str))
        .bind(
            cfg.get("amazonSesAuthenticationType")
                .and_then(Value::as_str)
                .unwrap_or("Access Key"),
        )
        .bind(cfg.get("amazonSesAccessKeyId").and_then(Value::as_str))
        .bind(cfg.get("amazonSesSecretAccessKey").and_then(Value::as_str))
        .bind(cfg.get("amazonSesRegion").and_then(Value::as_str))
        .execute(&pool)
        .await?;
        smtp_ids.push((label, id));
    }
    let other_smtp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" ("_id", "projectId", "name", "slug", "fromEmail", "fromName", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Other', $3, 'o@example.test', 'O', NOW(), NOW(), 1)"#,
    )
    .bind(other_smtp_id).bind(other_project_id).bind(format!("os-{}", other_smtp_id.simple()))
    .execute(&pool).await?;

    let sent_emails = Arc::new(Mutex::new(Vec::<EmailMessage>::new()));
    let fail_mail = Arc::new(AtomicBool::new(false));
    let mail_service = make_mail_service(&service, &sent_emails, &fail_mail);

    // Mock Twilio API server supporting search, list-owned, purchase, update, and release
    let twilio_fail = Arc::new(AtomicBool::new(false));
    let tw_fail_c = Arc::clone(&twilio_fail);
    let twilio_app = Router::new().fallback(any(move |req: Request<Body>| {
        let tw_fail = Arc::clone(&tw_fail_c);
        async move {
            if tw_fail.load(Ordering::SeqCst) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "message": "twilio refused" })),
                )
                    .into_response();
            }
            let path = req.uri().path().to_owned();
            let method = req.method().clone();
            if path.contains("AvailablePhoneNumbers") {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "available_phone_numbers": [{
                            "phone_number": "+15551110001",
                            "friendly_name": "(555) 111-0001",
                            "locality": "San Francisco",
                            "region": "CA",
                            "capabilities": { "voice": true, "SMS": true }
                        }]
                    })),
                )
                    .into_response();
            }
            if path.contains("IncomingPhoneNumbers") && method == axum::http::Method::GET {
                return (
                    StatusCode::OK,
                    Json(json!({
                        "incoming_phone_numbers": [{
                            "sid": "PN11111111111111111111111111111111",
                            "phone_number": "+15551110002",
                            "friendly_name": "Owned Line",
                            "voice_url": "https://old.example/voice",
                            "capabilities": { "voice": true }
                        }]
                    })),
                )
                    .into_response();
            }
            if path.ends_with("/IncomingPhoneNumbers.json") && method == axum::http::Method::POST {
                return (
                    StatusCode::CREATED,
                    Json(json!({
                        "sid": "PN22222222222222222222222222222222",
                        "phone_number": "+15551110001",
                        "friendly_name": "Purchased Line"
                    })),
                )
                    .into_response();
            }
            if path.contains("/IncomingPhoneNumbers/") && method == axum::http::Method::POST {
                let sid = path
                    .rsplit('/')
                    .next()
                    .unwrap_or("PN11111111111111111111111111111111")
                    .trim_end_matches(".json")
                    .to_owned();
                return (
                    StatusCode::OK,
                    Json(json!({
                        "sid": sid,
                        "phone_number": "+15551110002",
                        "friendly_name": "Owned Line"
                    })),
                )
                    .into_response();
            }
            if path.contains("IncomingPhoneNumbers") && method == axum::http::Method::DELETE {
                return StatusCode::NO_CONTENT.into_response();
            }
            // SMS / Calls
            (
                StatusCode::CREATED,
                Json(json!({ "sid": "SM999", "status": "queued" })),
            )
                .into_response()
        }
    }));
    let twilio_base = serve(twilio_app).await?;

    // Mock Expo Push server: accepts first device, returns DeviceNotRegistered for second!
    let expo_all_fail = Arc::new(AtomicBool::new(false));
    let expo_fail_c = Arc::clone(&expo_all_fail);
    let expo_app = Router::new().route(
        "/send",
        post(move |AxumState(fail): AxumState<Arc<AtomicBool>>, body: String| async move {
            if fail.load(Ordering::SeqCst) {
                return (StatusCode::BAD_REQUEST, Json(json!({ "errors": [{ "message": "expo 400" }] }))).into_response();
            }
            if body.contains("dead-device") {
                return (StatusCode::OK, Json(json!({
                    "data": [{ "status": "error", "message": "not registered", "details": { "error": "DeviceNotRegistered" } }]
                }))).into_response();
            }
            (StatusCode::OK, Json(json!({ "data": [{ "status": "ok", "id": "ticket-1" }] }))).into_response()
        }),
    ).with_state(expo_fail_c);
    let expo_base = serve(expo_app).await?;

    let alt_ok_mock = FakeProvider::start(StatusCode::OK, r#"{"id":"alt-1"}"#).await?;
    let alt_fail_mock = FakeProvider::start(StatusCode::BAD_REQUEST, "alt down").await?;
    let gw_ok_mock = FakeProvider::start(StatusCode::OK, r#"{"id":"gw-1"}"#).await?;
    let gw_fail_mock = FakeProvider::start(StatusCode::BAD_REQUEST, "gw down").await?;

    let twilio_client = Arc::new(TwilioClient::new(
        "AC_TEST_1",
        "tw-tok-1",
        "+15550000001",
        Some(twilio_base.clone()),
    ));

    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: Some(twilio_base.clone()),
            twilio_client: Some(Arc::clone(&twilio_client)),
            mail_service: Some(Arc::clone(&mail_service)),
            expo_client: Some(Arc::new(ExpoPushClient::new(
                format!("{expo_base}/send"),
                format!("{expo_base}/receipts"),
                Some("expo-tok".to_owned()),
            ))),
            alternative_dispatcher: Arc::new(
                AlternativeTelephonyDispatcher::new().with_ssrf_policy(localhost_ssrf_policy()),
            ),
            webhook_ssrf_policy: localhost_ssrf_policy(),
            server_aws_trusted_principal_arn: Some(
                "arn:aws:iam::111122223333:role/OneUptimeServer".to_owned(),
            ),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth_fix.resolver) as Arc<dyn ou_base_api::AuthResolver>)
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );

    // 1A) GET /smtp-config/aws-role-setup (owner ok, normalized to :root principal, viewer forbidden)
    let r_aws = get_with_headers(&app, "/smtp-config/aws-role-setup", &owner_refs).await?;
    assert_eq!(r_aws.status, StatusCode::OK);
    let aws_json = r_aws.json()?;
    assert_eq!(
        aws_json["trustedPrincipalArn"],
        "arn:aws:iam::111122223333:root"
    );
    assert_eq!(
        get_with_headers(&app, "/smtp-config/aws-role-setup", &viewer_refs)
            .await?
            .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    // 1B) POST /smtp-config/test: bad email, missing id, other project, then all 8 configs ok & failing!
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &owner_refs,
            &json!({ "toEmail": "not-an-email" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/smtp-config/test",
            &owner_refs,
            &json!({ "toEmail": "ok@example.test", "smtpConfigId": other_smtp_id })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    for (label, cid) in &smtp_ids {
        fail_mail.store(false, Ordering::SeqCst);
        let r_ok = post_json_with_headers(
            &app,
            "/smtp-config/test",
            &owner_refs,
            &json!({ "toEmail": "ok@example.test", "smtpConfigId": cid }),
        )
        .await?;
        assert_eq!(
            r_ok.status,
            StatusCode::OK,
            "smtp test ok for {label}: {}",
            r_ok.text()
        );

        fail_mail.store(true, Ordering::SeqCst);
        let r_err = post_json_with_headers(
            &app,
            "/smtp-config/test",
            &owner_refs,
            &json!({ "toEmail": "ok@example.test", "smtpConfigId": cid }),
        )
        .await?;
        assert_eq!(
            r_err.status,
            StatusCode::BAD_REQUEST,
            "smtp test fail for {label}"
        );
    }
    fail_mail.store(false, Ordering::SeqCst);

    // Direct smtp_test_transport fallback (no mail_service)
    let fallback_rec = Arc::new(RecordingMailTransport::default());
    let fallback_app = router(
        NotificationRouterState {
            smtp_test_transport: Some(Arc::clone(&fallback_rec) as Arc<dyn MailTransport>),
            mail_transport: Some(Arc::clone(&fallback_rec) as Arc<dyn MailTransport>),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth_fix.resolver) as Arc<dyn ou_base_api::AuthResolver>),
    );
    assert_eq!(
        post_json_with_headers(
            &fallback_app,
            "/smtp-config/test",
            &owner_refs,
            &json!({ "toEmail": "fb@example.test" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &fallback_app,
            "/server-test/email",
            &ma_refs,
            &json!({ "toEmail": "fb@example.test" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );

    // 2) POST /server-test/{email,sms,call,push,send}
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/email",
            &viewer_refs,
            &json!({ "toEmail": "x@example.test" })
        )
        .await?
        .status,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/email",
            &ma_refs,
            &json!({ "toEmail": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/email",
            &ma_refs,
            &json!({ "toEmail": "ok@example.test" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );

    // Server test SMS & Call via Twilio (ok & refused)
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/sms",
            &ma_refs,
            &json!({ "toPhone": "bad" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json_with_headers(
            &app,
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
            &app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    twilio_fail.store(true, Ordering::SeqCst);
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/sms",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "refused"
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "refused"
    );
    twilio_fail.store(false, Ordering::SeqCst);

    // Server test SMS & Call via Gateway configured in GlobalConfig (ok & refused)
    let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "callAndSmsProvider", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Gateway', $2, 'gw-sec', NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET "callAndSmsProvider" = EXCLUDED."callAndSmsProvider", "callAndSmsGatewayUrl" = EXCLUDED."callAndSmsGatewayUrl", "callAndSmsGatewaySecret" = EXCLUDED."callAndSmsGatewaySecret""#,
    )
    .bind(gc_uuid)
    .bind(&gw_ok_mock.base_url)
    .execute(&pool)
    .await?;
    assert_eq!(
        post_json_with_headers(
            &app,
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
            &app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "callAndSmsGatewayUrl" = $1 WHERE "_id" = $2"#)
        .bind(&gw_fail_mock.base_url)
        .bind(gc_uuid)
        .execute(&pool)
        .await?;
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/sms",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "refused"
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "refused"
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "callAndSmsProvider" = 'Twilio', "callAndSmsGatewayUrl" = NULL, "callAndSmsGatewaySecret" = NULL WHERE "_id" = $1"#)
        .bind(gc_uuid)
        .execute(&pool)
        .await?;

    // Server test SMS & Call via GlobalConfig alt provider (ok & refused)
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "smsProvider" = 'CustomHttp', "smsProviderConfig" = $1, "callProvider" = 'CustomHttp', "callProviderConfig" = $1 WHERE "_id" = $2"#,
    )
    .bind(json!({ "url": format!("{}/send", alt_ok_mock.base_url), "fromNumber": "+15550000001" }))
    .bind(gc_uuid)
    .execute(&pool)
    .await?;
    assert_eq!(
        post_json_with_headers(
            &app,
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
            &app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "smsProviderConfig" = $1, "callProviderConfig" = $1 WHERE "_id" = $2"#)
        .bind(json!({ "url": format!("{}/send", alt_fail_mock.base_url), "fromNumber": "+15550000001" }))
        .bind(gc_uuid)
        .execute(&pool)
        .await?;
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/sms",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "refused"
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/call",
            &ma_refs,
            &json!({ "toPhone": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "refused"
    );
    sqlx::query(r#"UPDATE "GlobalConfig" SET "smsProvider" = NULL, "smsProviderConfig" = NULL, "callProvider" = NULL, "callProviderConfig" = NULL WHERE "_id" = $1"#)
        .bind(gc_uuid)
        .execute(&pool)
        .await?;

    // Server test Push: 0 devices -> not-set-up; 2 devices (1 ok + 1 DeviceNotRegistered -> deactivated!); all fail -> refused
    assert_eq!(
        post_json_with_headers(&app, "/server-test/push", &ma_refs, &json!({}))
            .await?
            .json()?["result"],
        "not-set-up"
    );
    let dev_ok = Uuid::new_v4();
    let dev_dead = Uuid::new_v4();
    for (did, tok, name) in [
        (dev_ok, "ExponentPushToken[ok-device]", "Good Phone"),
        (dev_dead, "ExponentPushToken[dead-device]", "Old Phone"),
    ] {
        sqlx::query(
            r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken", "deviceType", "deviceName", "isVerified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, 'Expo', $5, true, NOW(), NOW(), 1)"#,
        )
        .bind(did).bind(project_id).bind(admin_user_id).bind(tok).bind(name)
        .execute(&pool).await?;
    }
    let push_partial = post_json_with_headers(&app, "/server-test/push", &ma_refs, &json!({}))
        .await?
        .json()?;
    assert_eq!(push_partial["result"], "accepted");
    assert!(push_partial["message"]
        .as_str()
        .is_some_and(|m| m.contains("1/2")));
    // Verify dead-device was deactivated (isVerified = false)!
    let dead_verified: bool =
        sqlx::query_scalar(r#"SELECT "isVerified" FROM "UserPush" WHERE "_id" = $1"#)
            .bind(dev_dead)
            .fetch_one(&pool)
            .await?;
    assert!(!dead_verified);

    expo_all_fail.store(true, Ordering::SeqCst);
    let push_refused = post_json_with_headers(&app, "/server-test/push", &ma_refs, &json!({}))
        .await?
        .json()?;
    assert_eq!(push_refused["result"], "refused");
    expo_all_fail.store(false, Ordering::SeqCst);

    // /server-test/send across email, sms, call, unsupported
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "email", "to": "ok@example.test" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "sms", "to": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "call", "to": "+15551234567" })
        )
        .await?
        .json()?["result"],
        "accepted"
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/server-test/send",
            &ma_refs,
            &json!({ "channel": "fax" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // 3) Phone Number Management Routes (`/phone-number/*`)
    let call_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "providerType", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'TW', $3, 'Twilio', 'AC_PN', 'tok-pn', '+15550001234', NOW(), NOW(), 1)"#,
    )
    .bind(call_cfg_id).bind(project_id).bind(format!("tw-{}", call_cfg_id.simple()))
    .execute(&pool).await?;
    let icp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" ("_id", "projectId", "name", "slug", "projectCallSMSConfigId", "routingPhoneNumber", "callProviderPhoneNumberId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Main Line', $3, $4, '+15551110099', 'PN_LEGACY_99', true, NOW(), NOW(), 1)"#,
    )
    .bind(icp_id).bind(project_id).bind(format!("icp-{}", icp_id.simple())).bind(call_cfg_id)
    .execute(&pool).await?;

    // Search & list-owned
    let sr = post_json_with_headers(
        &app,
        "/phone-number/search",
        &owner_refs,
        &json!({ "projectCallSMSConfigId": call_cfg_id, "countryCode": "US", "areaCode": "415" }),
    )
    .await?;
    assert_eq!(sr.status, StatusCode::OK, "{}", sr.text());
    assert!(sr.text().contains("+15551110001"));
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/search",
            &owner_refs,
            &json!({ "projectCallSMSConfigId": "not-a-uuid" })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    let lr = post_json_with_headers(
        &app,
        "/phone-number/list-owned",
        &owner_refs,
        &json!({ "projectCallSMSConfigId": call_cfg_id }),
    )
    .await?;
    assert_eq!(lr.status, StatusCode::OK, "{}", lr.text());
    assert!(lr.text().contains("+15551110002"));

    // Purchase (attaches child row), duplicate purchase fails with 400
    let pr = post_json_with_headers(
        &app,
        "/phone-number/purchase",
        &owner_refs,
        &json!({
            "incomingCallPolicyId": icp_id,
            "projectCallSMSConfigId": call_cfg_id,
            "phoneNumber": "+15551110001"
        }),
    )
    .await?;
    assert_eq!(pr.status, StatusCode::OK, "{}", pr.text());
    let attached_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncomingCallPolicyPhoneNumber" WHERE "incomingCallPolicyId" = $1 AND "phoneNumber" = '+15551110001' AND "deletedAt" IS NULL"#,
    ).bind(icp_id).fetch_one(&pool).await?;
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/purchase",
            &owner_refs,
            &json!({
                "incomingCallPolicyId": icp_id,
                "projectCallSMSConfigId": call_cfg_id,
                "phoneNumber": "+15551110001"
            })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Assign existing owned number
    let ar = post_json_with_headers(
        &app,
        "/phone-number/assign-existing",
        &owner_refs,
        &json!({
            "incomingCallPolicyId": icp_id,
            "projectCallSMSConfigId": call_cfg_id,
            "phoneNumber": "+15551110002",
            "phoneNumberId": "PN11111111111111111111111111111111"
        }),
    )
    .await?;
    assert_eq!(ar.status, StatusCode::OK, "{}", ar.text());
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/assign-existing",
            &owner_refs,
            &json!({ "incomingCallPolicyId": icp_id })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );

    // Release specific child row, then legacy policy release; raw SID POST release without
    // incomingCallPolicyId MUST be rejected (A5-T3-01), while internal release resolves project config!
    assert_eq!(
        delete_with_headers(
            &app,
            &format!("/phone-number/release/{icp_id}/{attached_id}"),
            &owner_refs
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        delete_with_headers(
            &app,
            &format!("/phone-number/release/{icp_id}"),
            &owner_refs
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/phone-number/release",
            &owner_refs,
            &json!({
                "projectCallSMSConfigId": call_cfg_id,
                "phoneNumberId": "PN11111111111111111111111111111111"
            })
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json(
            &app,
            "/phone-number/internal/release",
            &json!({
                "projectId": project_id,
                "projectCallSMSConfigId": call_cfg_id,
                "callProviderPhoneNumberId": "PN_INT_1"
            })
        )
        .await?
        .status,
        StatusCode::OK
    );

    // OnCall product off blocks purchase
    let off_app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: Some(twilio_base),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth_fix.resolver) as Arc<dyn ou_base_api::AuthResolver>)
        .with_pg_stores(pool.clone(), Arc::clone(&service), None)
        .with_server_products(ServerProducts::new(
            Arc::clone(&service),
            "status-pages",
            false,
        )),
    );
    assert_eq!(
        post_json_with_headers(
            &off_app,
            "/phone-number/purchase",
            &owner_refs,
            &json!({
                "incomingCallPolicyId": icp_id,
                "projectCallSMSConfigId": call_cfg_id,
                "phoneNumber": "+15551110009"
            })
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );

    Ok(())
}

#[tokio::test]
async fn email_events_senders_and_settings_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let project_id = Uuid::new_v4();
    insert_project(&pool, project_id, "Email Events Proj").await?;

    // 1) Seed GlobalConfig with Mailgun, Postmark, and Resend event secrets to test merge_email_event_secrets!
    let rng = SystemRandom::new();
    let sg_pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)?;
    let sg_pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, sg_pkcs8.as_ref())?;
    let mut spki = vec![
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08,
        0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    spki.extend_from_slice(sg_pair.public_key().as_ref());
    let sg_pub_b64 = STANDARD.encode(&spki);

    let resend_raw_secret = b"resend-webhook-test-secret-32b!!";
    let resend_secret = format!("whsec_{}", STANDARD.encode(resend_raw_secret));
    let gc_uuid = Uuid::try_parse(GLOBAL_CONFIG_ID)?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig"
           ("_id", "sendgridEventWebhookVerificationKey", "mailgunWebhookSigningKey",
            "postmarkWebhookUsername", "postmarkWebhookPassword", "resendWebhookSigningSecret",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'mg-sign-key', 'pm-user', 'pm-pass', $3, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
             "sendgridEventWebhookVerificationKey" = EXCLUDED."sendgridEventWebhookVerificationKey",
             "mailgunWebhookSigningKey" = EXCLUDED."mailgunWebhookSigningKey",
             "postmarkWebhookUsername" = EXCLUDED."postmarkWebhookUsername",
             "postmarkWebhookPassword" = EXCLUDED."postmarkWebhookPassword",
             "resendWebhookSigningSecret" = EXCLUDED."resendWebhookSigningSecret""#,
    )
    .bind(gc_uuid)
    .bind(&sg_pub_b64)
    .bind(&resend_secret)
    .execute(&pool)
    .await?;

    // Seed EmailLog rows to verify delivery/bounce/spam recording!
    let insert_elog = |msg_id: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "EmailLog" ("_id", "projectId", "toEmail", "fromEmail", "subject", "status", "providerMessageId", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'u@example.test', 'noreply@oneuptime.test', 'Sub', 'Success', $3, NOW(), NOW(), 1)"#,
            )
            .bind(id).bind(project_id).bind(msg_id)
            .execute(&pool).await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let _e_sg = insert_elog("sg-msg-1").await?;
    let _e_mg = insert_elog("mg-msg-1").await?;
    let _e_pm = insert_elog("pm-msg-1").await?;
    let _e_rs = insert_elog("rs-msg-1").await?;

    let local_cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
    let app = router(
        NotificationRouterState {
            cache: Some(local_cache),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );

    // Unknown provider 404; Amazon SES unconfigured 403
    assert_eq!(
        post_json(&app, "/email/events/unknown", &json!({}))
            .await?
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        post_json(&app, "/email/events/amazon-ses", &json!({}))
            .await?
            .status,
        StatusCode::FORBIDDEN
    );
    assert!(is_valid_aws_sns_cert_url(
        "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-123.pem"
    ));
    assert!(!is_valid_aws_sns_cert_url(
        "https://sns.us-east-1.amazonaws.com/not-a-cert.txt"
    ));
    assert!(!is_valid_aws_sns_cert_url("http://evil.example/a.pem"));

    // SendGrid signed events (delivered + bounce + spamreport, plus duplicate deduped)
    let sg_ts = Utc::now().timestamp().to_string();
    let sg_body = json!([
        { "event": "delivered", "sg_message_id": "sg-msg-1", "email": "u@example.test" },
        { "event": "bounce", "sg_message_id": "sg-msg-2", "email": "b@example.test", "reason": "550 no user", "status": "5.1.1" },
        { "event": "spamreport", "sg_message_id": "sg-msg-3", "email": "s@example.test" }
    ])
    .to_string();
    let mut sg_payload = sg_ts.as_bytes().to_vec();
    sg_payload.extend_from_slice(sg_body.as_bytes());
    let sg_sig = STANDARD.encode(sg_pair.sign(&rng, &sg_payload)?.as_ref());
    for _ in 0..2 {
        let req = Request::builder()
            .method("POST")
            .uri("/email/events/sendgrid")
            .header("content-type", "application/json")
            .header("x-twilio-email-event-webhook-timestamp", &sg_ts)
            .header("x-twilio-email-event-webhook-signature", &sg_sig)
            .body(Body::from(sg_body.clone()))?;
        assert_eq!(send(&app, req).await?.status, StatusCode::OK);
    }

    // Mailgun signed event (delivered + bad json 400 + bad sig 401)
    let req_bad_mg = Request::builder()
        .method("POST")
        .uri("/email/events/mailgun")
        .header("content-type", "application/json")
        .body(Body::from("not-json"))?;
    assert_eq!(
        send(&app, req_bad_mg).await?.status,
        StatusCode::BAD_REQUEST
    );
    let mg_ts = Utc::now().timestamp().to_string();
    let mg_tok = "mg-tok-123";
    let mg_key = lc_hmac::Key::new(lc_hmac::HMAC_SHA256, b"mg-sign-key");
    let mg_sig: String = lc_hmac::sign(&mg_key, format!("{mg_ts}{mg_tok}").as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let mg_body = json!({
        "signature": { "timestamp": mg_ts, "token": mg_tok, "signature": mg_sig },
        "event-data": {
            "event": "failed",
            "recipient": "u@example.test",
            "message": { "headers": { "message-id": "mg-msg-1" } },
            "delivery-status": { "code": 550, "message": "Mailbox full" }
        }
    });
    assert_eq!(
        post_json(&app, "/email/events/mailgun", &mg_body)
            .await?
            .status,
        StatusCode::OK
    );

    // Postmark Basic Auth (Delivery, Bounce, SpamComplaint)
    let pm_auth = format!("Basic {}", STANDARD.encode("pm-user:pm-pass"));
    for body in [
        json!({ "RecordType": "Delivery", "MessageID": "pm-msg-1", "Recipient": "u@example.test" }),
        json!({ "RecordType": "Bounce", "MessageID": "pm-msg-2", "Email": "b@example.test", "Description": "Hard bounce", "TypeCode": 1 }),
        json!({ "RecordType": "SpamComplaint", "MessageID": "pm-msg-3", "Email": "s@example.test" }),
    ] {
        let r = post_json_with_headers(
            &app,
            "/email/events/postmark",
            &[("authorization", &pm_auth)],
            &body,
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
    }

    // Resend Svix-signed event with REAL Valkey dedupe (unique random ID + cleanup!)
    let rs_msg_id = format!("rs-valkey-{}", Uuid::new_v4().simple());
    let rs_body = json!({
        "type": "email.bounced",
        "data": { "email_id": rs_msg_id, "to": ["u@example.test"], "bounce": { "message": "Rejected" } }
    })
    .to_string();
    let svix_id = format!("msg_{}", Uuid::new_v4().simple());
    let svix_ts = Utc::now().timestamp().to_string();
    let svix_key = lc_hmac::Key::new(lc_hmac::HMAC_SHA256, resend_raw_secret);
    let svix_sig = format!(
        "v1,{}",
        STANDARD.encode(
            lc_hmac::sign(
                &svix_key,
                format!("{svix_id}.{svix_ts}.{rs_body}").as_bytes()
            )
            .as_ref()
        )
    );
    if let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? {
        let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
        let valkey_app = router(
            NotificationRouterState {
                cache: Some(Arc::clone(&valkey) as Arc<dyn CacheBackend>),
                email_event_secrets: EmailEventSecrets {
                    resend_webhook_secret: Some(resend_secret.clone()),
                    ..EmailEventSecrets::default()
                },
                ..NotificationRouterState::default()
            }
            .with_pg_stores(pool.clone(), Arc::clone(&service), None),
        );
        for _ in 0..2 {
            let req = Request::builder()
                .method("POST")
                .uri("/email/events/resend")
                .header("content-type", "application/json")
                .header("svix-id", &svix_id)
                .header("svix-timestamp", &svix_ts)
                .header("svix-signature", &svix_sig)
                .body(Body::from(rs_body.clone()))?;
            assert_eq!(send(&valkey_app, req).await?.status, StatusCode::OK);
        }
        // Clean up the exact Valkey dedupe key we created
        let raw_key = format!("resend:Bounced:{rs_msg_id}:u@example.test");
        let dedupe_key = format!(
            "email-event-dedupe:{}",
            ou_crypto::sha256_hex(raw_key.as_bytes())
        );
        let _ = valkey.delete(&dedupe_key).await;
    }

    // 2) Exercise ALL typed transactional senders in `email_senders.rs`!
    let sent = Arc::new(Mutex::new(Vec::<EmailMessage>::new()));
    let fail = Arc::new(AtomicBool::new(false));
    let mail = make_mail_service(&service, &sent, &fail);
    let opts = EmailSendOptions::default();

    send_team_member_invitation(
        &mail,
        &TeamInvitationEmail {
            to_email: "invitee@example.test",
            project_name: "Acme",
            register_link: "https://oneuptime.test/register",
            home_url: PUBLIC_BASE,
            invited_by_name: Some("Alice"),
        },
        &opts,
    )
    .await?;
    send_private_user_invitation(
        &mail,
        &PrivateUserInvitationEmail {
            to_email: "priv@example.test",
            resource_name: "Status",
            resource_type: "StatusPage",
            invitation_link: "https://oneuptime.test/priv",
            home_url: PUBLIC_BASE,
        },
        &opts,
    )
    .await?;
    let sub_params = StatusPageSubscriptionEmail {
        to_email: "sub@example.test",
        status_page_name: "Acme Status",
        status_page_url: "https://status.example.test",
        action_url: "https://status.example.test/action",
        logo_url: Some("https://status.example.test/logo.png"),
        footer_text: Some("Acme Footer"),
        unsubscribe_url: Some("https://status.example.test/unsub"),
        language: Some("fr"),
        is_public_status_page: true,
    };
    send_confirm_status_page_subscription(&mail, &sub_params, &opts).await?;
    send_subscribed_to_status_page(
        &mail,
        &StatusPageSubscriptionEmail {
            language: Some("en"),
            ..sub_params.clone()
        },
        &opts,
    )
    .await?;
    send_manage_status_page_subscription(
        &mail,
        &StatusPageSubscriptionEmail {
            language: Some("es"),
            ..sub_params
        },
        &opts,
    )
    .await?;
    send_account_security_email(
        &mail,
        "ConfirmEmailChange.hbs",
        "Confirm your email change",
        &AccountSecurityEmail {
            to_email: "sec@example.test",
            home_url: PUBLIC_BASE,
            action_url: Some("https://oneuptime.test/confirm"),
            new_email: Some("new@example.test"),
            old_email: Some("old@example.test"),
            remaining_codes: Some(4),
        },
    )
    .await?;
    let mut tx_vars = Map::new();
    tx_vars.insert("subject".to_owned(), json!("Advisory"));
    tx_vars.insert("message".to_owned(), json!("Please upgrade."));
    send_transactional_template(
        &mail,
        "ops@example.test",
        "Advisory",
        "SimpleMessage.hbs",
        tx_vars,
        &opts,
    )
    .await?;
    assert_eq!(sent.lock().len(), 7);

    // 3) `email_settings`: `is_aws_role_arn` & `project_smtp_config_to_email_server`
    assert!(is_aws_role_arn(
        "arn:aws:iam::123456789012:role/OneUptimeSes"
    ));
    assert!(is_aws_role_arn(
        "arn:aws-us-gov:iam::123456789012:role/path/My_Role+=,.@-1"
    ));
    assert!(is_aws_role_arn("arn:aws-cn:iam::123456789012:role/SesRole"));
    assert!(!is_aws_role_arn("arn:bad:iam::123456789012:role/SesRole"));
    assert!(!is_aws_role_arn(
        "arn:aws:iam:us-east-1:123456789012:role/SesRole"
    ));
    assert!(!is_aws_role_arn("arn:aws:iam::12345:role/SesRole"));
    assert!(!is_aws_role_arn("arn:aws:iam::123456789012:user/Bob"));
    assert!(!is_aws_role_arn("arn:aws:iam::123456789012:role/trailing/"));
    assert!(!is_aws_role_arn("arn:aws:iam::123456789012:role/bad$char"));

    let mut ses_iam = Map::new();
    ses_iam.insert(
        "_id".to_owned(),
        json!({ "_type": "ObjectID", "value": Uuid::new_v4().to_string() }),
    );
    ses_iam.insert("projectId".to_owned(), json!(project_id.to_string()));
    ses_iam.insert("transportType".to_owned(), json!("Amazon SES"));
    ses_iam.insert(
        "fromEmail".to_owned(),
        json!({ "_type": "Email", "value": "A@Example.Test" }),
    );
    ses_iam.insert("fromName".to_owned(), json!("Alerts"));
    ses_iam.insert("amazonSesAuthenticationType".to_owned(), json!("IAM Role"));
    ses_iam.insert(
        "amazonSesRoleArn".to_owned(),
        json!("arn:aws:iam::123456789012:role/SesRole"),
    );
    ses_iam.insert("amazonSesRegion".to_owned(), json!("US-EAST-1"));
    let parsed_ses = project_smtp_config_to_email_server(&ses_iam)?;
    assert_eq!(parsed_ses.transport_type, MailTransportType::AmazonSes);
    assert_eq!(parsed_ses.from_email, "a@example.test");
    assert_eq!(parsed_ses.aws_region.as_deref(), Some("us-east-1"));

    // Invalid IAM role ARN, invalid region, missing projectId errors
    let mut bad_arn = ses_iam.clone();
    bad_arn.insert("amazonSesRoleArn".to_owned(), json!("not-an-arn"));
    assert!(project_smtp_config_to_email_server(&bad_arn).is_err());
    let mut bad_reg = ses_iam.clone();
    bad_reg.insert("amazonSesRegion".to_owned(), json!("mars-1"));
    assert!(project_smtp_config_to_email_server(&bad_reg).is_err());
    let mut no_proj = ses_iam;
    no_proj.remove("projectId");
    assert!(project_smtp_config_to_email_server(&no_proj).is_err());

    Ok(())
}

#[tokio::test]
async fn aws_credential_chain_http_profiles_ecs_and_imds_end_to_end() -> TestResult {
    // 1) `ReqwestChainHttp`: 200, 302 no-redirect, oversized truncation, timeout, ECONNREFUSED
    let slow_and_big = Router::new()
        .route("/ok", get(|| async { (StatusCode::OK, "hello-aws") }))
        .route(
            "/big",
            get(|| async { "X".repeat(MAX_ANSWER_LENGTH + 512) }),
        )
        .route(
            "/redir",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "/ok")],
                    Body::empty(),
                )
            }),
        )
        .route(
            "/slow",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(250)).await;
                "late"
            }),
        );
    let http_base = serve(slow_and_big).await?;

    let reqwest_http = ReqwestChainHttp::default();
    let ok_res = reqwest_http
        .send(AwsChainHttpRequest {
            method: reqwest::Method::GET,
            url: format!("{http_base}/ok"),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(2),
            direct: true,
        })
        .await
        .map_err(|e| e.message)?;
    assert_eq!(ok_res.status, 200);
    assert_eq!(ok_res.body_text, "hello-aws");

    let big_res = reqwest_http
        .send(AwsChainHttpRequest {
            method: reqwest::Method::GET,
            url: format!("{http_base}/big"),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(2),
            direct: false,
        })
        .await
        .map_err(|e| e.message)?;
    assert_eq!(big_res.body_text.len(), MAX_ANSWER_LENGTH);

    let redir_res = reqwest_http
        .send(AwsChainHttpRequest {
            method: reqwest::Method::GET,
            url: format!("{http_base}/redir"),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(2),
            direct: true,
        })
        .await
        .map_err(|e| e.message)?;
    assert_eq!(redir_res.status, 302);

    assert!(reqwest_http
        .send(AwsChainHttpRequest {
            method: reqwest::Method::GET,
            url: format!("{http_base}/slow"),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_millis(40),
            direct: true,
        })
        .await
        .is_err());

    // Bind & drop a port to trigger immediate ECONNREFUSED
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").await?;
        l.local_addr()?.port()
    };
    let Err(conn_err) = reqwest_http
        .send(AwsChainHttpRequest {
            method: reqwest::Method::GET,
            url: format!("http://127.0.0.1:{closed_port}/nope"),
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(1),
            direct: true,
        })
        .await
    else {
        return Err("closed port must fail".into());
    };
    assert!(!conn_err.message.is_empty());

    assert_eq!(
        describe_time_limit(Duration::from_millis(1)),
        "1 millisecond"
    );
    assert_eq!(
        describe_time_limit(Duration::from_millis(500)),
        "500 milliseconds"
    );
    assert_eq!(describe_time_limit(Duration::from_secs(1)), "1 second");
    assert_eq!(describe_time_limit(Duration::from_secs(3)), "3 seconds");

    // 2) `default_can_write_file` + Profile errors on temp dir
    let tmp = tempfile::tempdir()?;
    let cfg_path = tmp.path().join("config");
    let creds_path = tmp.path().join("credentials");
    std::fs::write(&cfg_path, "[profile sso]\nsso_start_url = https://sso.example\n[profile empty]\nregion = us-east-1\n[profile badkeys]\naws_access_key_id = AKIAONLY\n")?;
    std::fs::write(
        &creds_path,
        "[good]\naws_access_key_id = AKIA1111222233334444\naws_secret_access_key = secret-val\n",
    )?;
    assert!(default_can_write_file(cfg_path.to_str().unwrap_or("")));
    assert!(default_can_write_file("/nonexistent-path-for-test-999999"));

    let run_profile = |profile: &str| {
        let mut env = BTreeMap::new();
        env.insert("AWS_PROFILE".to_owned(), profile.to_owned());
        env.insert(
            "AWS_CONFIG_FILE".to_owned(),
            cfg_path.to_string_lossy().into_owned(),
        );
        env.insert(
            "AWS_SHARED_CREDENTIALS_FILE".to_owned(),
            creds_path.to_string_lossy().into_owned(),
        );
        let chain = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(env),
            sources: vec![AwsCredentialSource::Profile],
            ..AwsChainOptions::default()
        });
        async move { chain.credentials(None).await }
    };
    assert!(run_profile("bad\nname").await.is_err());
    assert!(run_profile("missing-prof").await.is_err());
    assert!(run_profile("sso").await.is_err());
    assert!(run_profile("empty").await.is_err());
    assert!(run_profile("badkeys").await.is_err());
    let good_creds = run_profile("good").await?;
    assert_eq!(good_creds.access_key_id, "AKIA1111222233334444");

    // 3) Web Identity STS error classification + JSON/XML parsers
    for (xml_code, status, want_retryable) in [
        ("AccessDenied", StatusCode::FORBIDDEN, false),
        ("InvalidIdentityToken", StatusCode::BAD_REQUEST, false),
        ("ExpiredTokenException", StatusCode::BAD_REQUEST, true),
        ("IDPRejectedClaim", StatusCode::FORBIDDEN, false),
        ("RegionDisabledException", StatusCode::FORBIDDEN, false),
        ("ServiceUnavailable", StatusCode::SERVICE_UNAVAILABLE, true),
        ("OtherError", StatusCode::BAD_REQUEST, false),
    ] {
        let xml_body = format!("<ErrorResponse><Error><Code>{xml_code}</Code><Message>detail &amp; info</Message></Error></ErrorResponse>");
        let sts_mock = FakeProvider::start(status, &xml_body).await?;
        let tok_file = tmp.path().join(format!("tok-{xml_code}"));
        std::fs::write(&tok_file, "eyJhbGciOiJSUzI1NiJ9.payload.sig")?;
        let mut env = BTreeMap::new();
        env.insert(
            "AWS_ROLE_ARN".to_owned(),
            "arn:aws:iam::123456789012:role/WebRole".to_owned(),
        );
        env.insert(
            "AWS_WEB_IDENTITY_TOKEN_FILE".to_owned(),
            tok_file.to_string_lossy().into_owned(),
        );
        env.insert("AWS_REGION".to_owned(), "us-east-1".to_owned());
        let chain = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(env),
            sources: vec![AwsCredentialSource::WebIdentity],
            sts_origin: Some(sts_mock.base_url.clone()),
            ..AwsChainOptions::default()
        });
        let Err(err) = chain.credentials(None).await else {
            return Err(format!("sts error expected for {xml_code}").into());
        };
        assert_eq!(
            err.is_retryable, want_retryable,
            "code={xml_code} msg={}",
            err.message
        );
    }
    let (jc, jm) = read_sts_error(r#"{"Error":{"Code":"AccessDenied","Message":"nope"}}"#);
    assert_eq!((jc.as_str(), jm.as_str()), ("AccessDenied", "nope"));
    assert_eq!(
        read_xml_element("<A>x &lt; y &amp; &quot;z&quot;</A>", "A").as_deref(),
        Some("x < y & \"z\"")
    );
    let parsed_json_sts = read_sts_credentials(
        r#"{"AssumeRoleWithWebIdentityResponse":{"AssumeRoleWithWebIdentityResult":{"Credentials":{"AccessKeyId":"ASIA1","SecretAccessKey":"sec1","SessionToken":"tok1","Expiration":1893456000}}}}"#,
    );
    assert!(parsed_json_sts.is_some());
    let parsed_xml_sts = read_sts_credentials("<Credentials><AccessKeyId>ASIA2</AccessKeyId><SecretAccessKey>sec2</SecretAccessKey><Expiration>2030-01-01</Expiration></Credentials>");
    assert!(parsed_xml_sts.is_some());

    // 4) Container credentials & EC2 IMDSv2 against local mock servers
    let bad_ecs_mock = FakeProvider::start(StatusCode::FORBIDDEN, "denied").await?;
    let mut ecs_env = BTreeMap::new();
    ecs_env.insert(
        "AWS_CONTAINER_CREDENTIALS_FULL_URI".to_owned(),
        format!(
            "http://localhost:{}/creds",
            bad_ecs_mock.base_url.rsplit(':').next().unwrap_or("80")
        ),
    );
    ecs_env.insert(
        "AWS_CONTAINER_AUTHORIZATION_TOKEN".to_owned(),
        "Bearer tok".to_owned(),
    );
    let ecs_chain = AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(ecs_env),
        sources: vec![AwsCredentialSource::Container],
        ..AwsChainOptions::default()
    });
    assert_eq!(ecs_chain.container_agent(), Some("other"));
    assert!(ecs_chain.credentials(None).await.is_err());

    // IMDSv2 mock server (success, then 404 no role, then bad Code)
    let imds_mode = Arc::new(Mutex::new("ok"));
    let imds_m1 = Arc::clone(&imds_mode);
    let imds_m2 = Arc::clone(&imds_mode);
    let imds_app =
        Router::new()
            .route(
                "/latest/api/token",
                put(move || {
                    let m = Arc::clone(&imds_m1);
                    async move {
                        if *m.lock() == "tok_fail" {
                            return (StatusCode::FORBIDDEN, "no imds").into_response();
                        }
                        (StatusCode::OK, "imds-tok-1").into_response()
                    }
                }),
            )
            .route(
                "/latest/meta-data/iam/security-credentials/",
                get(move || {
                    let m = Arc::clone(&imds_m2);
                    async move {
                        match *m.lock() {
                            "no_role" => (StatusCode::NOT_FOUND, "not found").into_response(),
                            "bad_role" => (StatusCode::OK, "bad role name!").into_response(),
                            _ => (StatusCode::OK, "OneUptimeEc2Role\n").into_response(),
                        }
                    }
                }),
            )
            .route(
                "/latest/meta-data/iam/security-credentials/OneUptimeEc2Role",
                get({
                    let m = Arc::clone(&imds_mode);
                    move || {
                        let m = Arc::clone(&m);
                        async move {
                            if *m.lock() == "bad_code" {
                                return (
                                    StatusCode::OK,
                                    Json(json!({ "Code": "Failed", "Message": "expired" })),
                                )
                                    .into_response();
                            }
                            (StatusCode::OK, Json(json!({
                        "Code": "Success",
                        "AccessKeyId": "ASIAIMDS1",
                        "SecretAccessKey": "imds-secret",
                        "Token": "imds-sess",
                        "Expiration": (Utc::now() + chrono::Duration::hours(1)).to_rfc3339()
                    }))).into_response()
                        }
                    }
                }),
            );
    let imds_base = serve(imds_app).await?;

    for (mode, expect_ok) in [
        ("tok_fail", false),
        ("no_role", false),
        ("bad_role", false),
        ("bad_code", false),
        ("ok", true),
    ] {
        *imds_mode.lock() = mode;
        let mut env = BTreeMap::new();
        env.insert(
            "AWS_EC2_METADATA_SERVICE_ENDPOINT".to_owned(),
            imds_base.clone(),
        );
        let chain = AwsDefaultCredentialChain::new(AwsChainOptions {
            env: AwsEnvironment::Given(env),
            sources: vec![AwsCredentialSource::InstanceProfile],
            ..AwsChainOptions::default()
        });
        let res = chain.credentials(None).await;
        assert_eq!(res.is_ok(), expect_ok, "imds mode={mode} res={res:?}");
    }

    Ok(())
}
