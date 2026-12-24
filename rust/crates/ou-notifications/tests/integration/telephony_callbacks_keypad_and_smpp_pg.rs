//! Live PostgreSQL + mock TCP/TLS/HTTP integration tests covering:
//! - `telephony_config` (`ServerTwilioConfig`, `ServerTelephonyConfig`, `load_server_telephony_config_via_service`,
//!   `load_server_telephony_config_with_pool`, env overrides, `record_or_defer_owner_email` burst bundling & opt-out,
//!   verification message builders, user-local timestamps, GSM-7 look-alikes)
//! - `smpp_snpp` & `voice_sms::alternative_providers` (SNPP TCP & TLS `rcgen` mock server with all protocol errors
//!   & level-1 fallback, SMPP PDU/TLV/TON-NPI/validation + live PG `StoreSmppReceipts`/`apply_smpp_delivery_receipt`,
//!   Polly voice/SSML, Telnyx TeXML, SSRF refusals)
//! - `router::alt_callbacks`, `router::callback_gateway_handlers`, `router::sms_call_handlers` (all SMS & Call
//!   status/answer callbacks across Gateway, AWS, Telnyx Ed25519, Vonage HS256 JWT, Plivo v3 HMAC, Azure ACS,
//!   Sinch HMAC, SIP Voice Gateway HMAC; `/call-and-sms-gateway/{send,test}`; `/sms/send` & `/call/make-call` via
//!   project alt provider & `callRequest.data` steps)
//! - `router::call_keypad`, `router::incoming_call::handlers`, `router::messaging_handlers` (`PgCallKeypadHandler`
//!   across Incident/Alert/IncidentEpisode/AlertEpisode + pass-on + replay; incoming call escalation/repeat/completed/
//!   caller-hung-up/missed-call; Telegram connect/verify/register-webhook/rollback/webhook-info/test)

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use aws_lc_rs::hmac as lc_hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{TimeZone, Utc};
use hmac::{Hmac, Mac};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_delivery_ledger::DeliveryConfig;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::messaging_push::TelegramClient;
use ou_notifications::router::alt_callbacks::{
    apply_smpp_delivery_receipt, project_call_sms_config_to_alternative_config,
    AltProviderCallbackSecrets, SinchVoiceAppSecret, StoreSmppReceipts,
};
use ou_notifications::router::call_keypad::{
    sign_on_call_keypad_token, CacheKeypadReplayGuard, CallKeypadHandler, CallKeypadPrompt,
    KeypadPressRequest, PgCallKeypadHandler,
};
use ou_notifications::router::stores::{NotificationDataStore, PgNotificationDataStore};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::smpp_session::{SmppDeliveryReceipt, SmppReceipts};
use ou_notifications::smpp_snpp::{
    decode_smpp_pdu, decode_smpp_tlvs, encode_smpp_enquire_link_pdu, encode_smpp_submit_sm_pdu,
    encode_smpp_unbind_pdu, infer_address_ton_npi, send_smpp_sms, send_snpp_page, SmppSendRequest,
    SmppSettings, SmppSubmitSmParams, SmppTlv, SnppSendRequest,
};
use ou_notifications::telephony_config::{
    build_channel_verification_call, build_channel_verification_email,
    build_channel_verification_sms, build_incoming_call_number_verification_sms,
    build_telegram_verification_info, code_not_sent_message, fit_notification_sms_for_sending,
    format_time_in_user_preference, load_server_telephony_config_via_service,
    load_server_telephony_config_with_pool, record_or_defer_owner_email, to_gsm7_message,
    EmailRollupDecision, ServerGatewayConfig, ServerTelephonyConfig, ServerTwilioConfig,
};
use ou_notifications::voice_sms::{
    build_polly_ssml, build_telnyx_texml, compute_twilio_signature, resolve_polly_voice_id,
    sign_sinch_voice_request, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, TelephonyError, TelephonyProviderKind, TwimlStep,
};
use parking_lot::Mutex;
use rcgen::{CertificateParams, CertifiedIssuer, DnType, KeyPair as RcgenKeyPair, SanType};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio_rustls::rustls::pki_types::pem::PemObject;
use tokio_rustls::rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::router_support::{
    post_json, post_json_with_headers, router, send, FakeProvider, TestAuthFixture, TestResult,
};
use crate::telephony_support::project_config;

#[derive(Debug)]
struct Batch4MailTransport {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
}

#[async_trait]
impl MailTransport for Batch4MailTransport {
    fn provider_name(&self) -> &'static str {
        "Batch4Test"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push(message.clone());
        Ok(Some("b4-msg-1".to_owned()))
    }
}

#[derive(Debug)]
struct Batch4MailTransports {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
}

#[async_trait]
impl MailTransports for Batch4MailTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Batch4MailTransport {
            sent: Arc::clone(&self.sent),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Batch4MailTransport {
            sent: Arc::clone(&self.sent),
        })
    }
}

const PUBLIC_BASE: &str = "https://oneuptime.test";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "batch4-encryption-secret".to_owned(),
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

async fn insert_project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("p-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn insert_user(pool: &PgPool, name: &str, email: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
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
    Ok(id)
}

fn plivo_v3_sig(
    auth_token: &str,
    url: &str,
    form: &BTreeMap<String, Vec<String>>,
    nonce: &str,
) -> String {
    let mut base = url.to_owned();
    if !form.is_empty() {
        let mut sorted: Vec<String> = Vec::new();
        for (k, vals) in form {
            for v in vals {
                sorted.push(format!("{k}{v}"));
            }
        }
        sorted.sort();
        base.push(if url.contains('?') { '.' } else { '?' });
        base.push_str(&sorted.join(""));
    }
    base.push('.');
    base.push_str(nonce);
    let key = lc_hmac::Key::new(lc_hmac::HMAC_SHA256, auth_token.as_bytes());
    STANDARD.encode(lc_hmac::sign(&key, base.as_bytes()).as_ref())
}

fn vonage_hs256_jwt(secret: &str, body: &[u8]) -> String {
    let now = Utc::now().timestamp();
    let payload_hash = hex::encode(Sha256::digest(body));
    let header = URL_SAFE_NO_PAD.encode(json!({ "alg": "HS256", "typ": "JWT" }).to_string());
    let claims = URL_SAFE_NO_PAD
        .encode(json!({ "iat": now, "exp": now + 300, "payload_hash": payload_hash }).to_string());
    let signing_input = format!("{header}.{claims}");
    let key = lc_hmac::Key::new(lc_hmac::HMAC_SHA256, secret.as_bytes());
    let sig = URL_SAFE_NO_PAD.encode(lc_hmac::sign(&key, signing_input.as_bytes()).as_ref());
    format!("{signing_input}.{sig}")
}

fn hmac_sha256_hex_prefixed(
    secret: &str,
    body: &[u8],
) -> Result<String, Box<dyn std::error::Error>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(body);
    Ok(format!(
        "sha256={}",
        hex::encode(mac.finalize().into_bytes())
    ))
}

#[tokio::test]
async fn telephony_config_loaders_email_rollup_and_sms_helpers_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);

    // 1) ServerTwilioConfig & ServerTelephonyConfig unit logic
    let tw_sms_only = ServerTwilioConfig {
        account_sid: "AC123".to_owned(),
        auth_token: "tok-123".to_owned(),
        primary_phone_number: "+15550001111".to_owned(),
        secondary_phone_numbers: vec!["+15550002222".to_owned()],
        sms_phone_numbers: vec!["+15550003333".to_owned()],
        used_for: "SMS only".to_owned(),
        call_voice: Some("Polly.Joanna".to_owned()),
    };
    assert!(tw_sms_only.can_send_sms());
    assert!(!tw_sms_only.can_send_calls());
    assert_eq!(tw_sms_only.sms_from_number(), "+15550003333");
    let _sms_client = tw_sms_only.to_client(false, Some("http://127.0.0.1:9".to_owned()));
    let _call_client = tw_sms_only.to_client(true, None);

    let tw_calls_only = ServerTwilioConfig {
        used_for: "Calls only".to_owned(),
        sms_phone_numbers: Vec::new(),
        ..tw_sms_only.clone()
    };
    assert!(!tw_calls_only.can_send_sms());
    assert!(tw_calls_only.can_send_calls());
    assert_eq!(tw_calls_only.sms_from_number(), "+15550001111");

    let cfg_obj = ServerTelephonyConfig {
        twilio: Some(tw_sms_only.clone()),
        gateway: Some(ServerGatewayConfig {
            url: "https://gw.example".to_owned(),
            secret: "gw-sec".to_owned(),
        }),
        sms_alt_provider: Some(AlternativeProviderConfig {
            kind: TelephonyProviderKind::Plivo,
            api_key: "AUTH_ID".to_owned(),
            api_secret: Some("AUTH_TOK".to_owned()),
            webhook_secret: Some("AUTH_TOK".to_owned()),
            ..AlternativeProviderConfig::default()
        }),
        call_alt_provider: Some(AlternativeProviderConfig {
            kind: TelephonyProviderKind::Vonage,
            api_key: "APP_ID".to_owned(),
            api_secret: Some("PRIVATE_KEY".to_owned()),
            ..AlternativeProviderConfig::default()
        }),
        ..ServerTelephonyConfig::default()
    };
    assert!(cfg_obj.twilio_credentials(false).is_some());
    assert!(cfg_obj.twilio_credentials(true).is_none());
    assert_eq!(cfg_obj.twilio_auth_token(), Some("tok-123"));
    assert_eq!(
        cfg_obj.gateway_config(),
        Some(("https://gw.example".to_owned(), "gw-sec".to_owned()))
    );
    let _gw_client = cfg_obj.gateway.as_ref().ok_or("missing gw")?.to_client();
    // Each channel's webhooks are checked with what its own provider has for them.
    for (provider, is_call, secret) in [
        (TelephonyProviderKind::Plivo, false, Some("AUTH_TOK")),
        (TelephonyProviderKind::Plivo, true, None),
        (TelephonyProviderKind::Vonage, true, None),
        (TelephonyProviderKind::Telnyx, false, None),
    ] {
        assert_eq!(cfg_obj.webhook_secret(provider, is_call), secret);
    }

    // 2) Live Postgres GlobalConfig row loaded via BOTH PgService and raw PgPool
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "createdAt", "updatedAt", "version",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "twilioSecondaryPhoneNumbers", "twilioSmsPhoneNumbers", "twilioUsedFor", "twilioCallVoice",
               "callAndSmsProvider", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret",
               "smsProvider", "smsProviderConfig", "smsProviderSecrets",
               "callProvider", "callProviderConfig", "callProviderSecrets",
               "metaWhatsAppAccessToken", "metaWhatsAppPhoneNumberId", "metaWhatsAppAppSecret", "metaWhatsAppWebhookVerifyToken",
               "telegramBotToken", "telegramBotUsername", "telegramWebhookSecretToken", "telegramPollForUpdates"
           ) VALUES (
               $1, NOW(), NOW(), 1,
               'AC_DB', 'tok_db', '+15551110000',
               '+15551110001,+15551110002', '+15551110003', 'Calls and SMS', 'Polly.Matthew',
               'Gateway', 'https://gw.db.test', 'gw-db-secret',
               'Telnyx', '{"fromNumber":"+15559990000"}'::jsonb, '{"apiKey":"KEY_SMS"}',
               'Plivo', '{"authId":"PL_ID","fromNumber":"+15558880000"}'::jsonb, '{"authToken":"PL_TOK"}',
               'wa-tok', 'wa-phone', 'wa-app-sec', 'wa-verify',
               'tg-tok', 'ou_bot', 'tg-sec', true
           )
           ON CONFLICT ("_id") DO UPDATE SET
               "twilioAccountSID" = EXCLUDED."twilioAccountSID",
               "twilioAuthToken" = EXCLUDED."twilioAuthToken",
               "twilioPrimaryPhoneNumber" = EXCLUDED."twilioPrimaryPhoneNumber",
               "twilioSecondaryPhoneNumbers" = EXCLUDED."twilioSecondaryPhoneNumbers",
               "twilioSmsPhoneNumbers" = EXCLUDED."twilioSmsPhoneNumbers",
               "twilioUsedFor" = EXCLUDED."twilioUsedFor",
               "twilioCallVoice" = EXCLUDED."twilioCallVoice",
               "callAndSmsProvider" = EXCLUDED."callAndSmsProvider",
               "callAndSmsGatewayUrl" = EXCLUDED."callAndSmsGatewayUrl",
               "callAndSmsGatewaySecret" = EXCLUDED."callAndSmsGatewaySecret",
               "smsProvider" = EXCLUDED."smsProvider",
               "smsProviderConfig" = EXCLUDED."smsProviderConfig",
               "smsProviderSecrets" = EXCLUDED."smsProviderSecrets",
               "callProvider" = EXCLUDED."callProvider",
               "callProviderConfig" = EXCLUDED."callProviderConfig",
               "callProviderSecrets" = EXCLUDED."callProviderSecrets",
               "metaWhatsAppAccessToken" = EXCLUDED."metaWhatsAppAccessToken",
               "metaWhatsAppPhoneNumberId" = EXCLUDED."metaWhatsAppPhoneNumberId",
               "metaWhatsAppAppSecret" = EXCLUDED."metaWhatsAppAppSecret",
               "metaWhatsAppWebhookVerifyToken" = EXCLUDED."metaWhatsAppWebhookVerifyToken",
               "telegramBotToken" = EXCLUDED."telegramBotToken",
               "telegramBotUsername" = EXCLUDED."telegramBotUsername",
               "telegramWebhookSecretToken" = EXCLUDED."telegramWebhookSecretToken",
               "telegramPollForUpdates" = EXCLUDED."telegramPollForUpdates""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    let via_svc = load_server_telephony_config_via_service(&service, &|_| None).await;
    assert_eq!(
        via_svc.twilio.as_ref().map(|t| t.account_sid.as_str()),
        Some("AC_DB")
    );
    assert_eq!(
        via_svc.sms_alt_provider.as_ref().map(|p| p.kind),
        Some(TelephonyProviderKind::Telnyx)
    );
    assert_eq!(
        via_svc.call_alt_provider.as_ref().map(|p| p.kind),
        Some(TelephonyProviderKind::Plivo)
    );
    assert_eq!(via_svc.telegram.bot_username.as_deref(), Some("ou_bot"));
    assert!(via_svc.telegram.poll_for_updates);

    let via_pool = load_server_telephony_config_with_pool(&pool, &|_| None, |v| v).await;
    assert_eq!(
        via_pool.twilio.as_ref().map(|t| t.account_sid.as_str()),
        Some("AC_DB")
    );
    assert_eq!(
        via_pool.whatsapp.phone_number_id.as_deref(),
        Some("wa-phone")
    );

    // Environment overrides take precedence over GlobalConfig (including Gateway extraction)
    let env_map: HashMap<&str, &str> = HashMap::from([
        ("GLOBAL_TWILIO_ACCOUNT_SID", "AC_ENV"),
        ("GLOBAL_TWILIO_AUTH_TOKEN", "tok_env"),
        ("GLOBAL_TWILIO_PRIMARY_PHONE_NUMBER", "+15557770000"),
        ("GLOBAL_SMS_PROVIDER", "CallAndSmsGateway"),
        (
            "GLOBAL_SMS_PROVIDER_CONFIG_JSON",
            r#"{"url":"https://gw.env.test"}"#,
        ),
        (
            "GLOBAL_SMS_PROVIDER_SECRETS_JSON",
            r#"{"secret":"gw-env-sec"}"#,
        ),
        ("GLOBAL_CALL_PROVIDER", "Twilio"),
    ]);
    let via_env = load_server_telephony_config_with_pool(
        &pool,
        &|k| env_map.get(k).map(|v| (*v).to_owned()),
        |v| v,
    )
    .await;
    assert_eq!(
        via_env.twilio.as_ref().map(|t| t.account_sid.as_str()),
        Some("AC_ENV")
    );
    assert_eq!(
        via_env.gateway.as_ref().map(|g| g.url.as_str()),
        Some("https://gw.env.test")
    );

    // 3) Owner email burst rollup on live Postgres (4 immediate, 5th deferred, opt-out immediate)
    let project_id = insert_project(&pool, "Rollup Proj").await?;
    let user_id = insert_user(&pool, "Alice Rollup", "alice-rollup@example.test").await?;
    let mut vars = Map::new();
    vars.insert(
        "customPageLink".to_owned(),
        json!("https://app.example/incidents/1"),
    );
    vars.insert("incidentSeverity".to_owned(), json!("Critical"));
    vars.insert("incidentSeverityColor".to_owned(), json!("#ff0000"));
    vars.insert("currentState".to_owned(), json!("Investigating"));
    vars.insert("currentStateColor".to_owned(), json!("#abc"));
    let env = EmailEnvelope {
        subject: "Incident {{title}} down".to_owned(),
        is_subject_literal: true,
        template_type: None,
        vars,
        body: None,
        language: None,
    };
    let now = Utc::now();
    for i in 0..5 {
        let dec = record_or_defer_owner_email(
            &pool,
            project_id,
            user_id,
            "Alice-Rollup@example.test",
            "Send incident created notification when I am the owner of the incident",
            &env,
            now,
        )
        .await;
        if i < 4 {
            assert_eq!(dec, EmailRollupDecision::SendNow);
        } else {
            assert_eq!(dec, EmailRollupDecision::DeferredToRollup);
        }
    }
    let deferred_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationEmailRollupItem"
           WHERE "projectId" = $1 AND "userId" = $2 AND "sentAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(deferred_count, 1);

    // Opt-out disables deferral
    sqlx::query(
        r#"INSERT INTO "UserNotificationEmailRollupSetting"
           ("_id", "projectId", "userId", "isEnabled", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, false, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(user_id)
    .execute(&pool)
    .await?;
    assert_eq!(
        record_or_defer_owner_email(
            &pool,
            project_id,
            user_id,
            "alice-rollup@example.test",
            "Send incident created notification when I am the owner of the incident",
            &env,
            now,
        )
        .await,
        EmailRollupDecision::SendNow
    );

    // 4) Channel verification builders, timezone formatting, GSM-7 look-alikes & truncation without URL
    let ver_email = build_channel_verification_email(" 123456 ");
    assert_eq!(ver_email.vars["code"], "123456");
    // The subject is the title in the email too.
    assert_eq!(ver_email.subject, "Verify this email address");
    assert_eq!(ver_email.vars["subject"], "Verify this email address");
    assert_eq!(
        build_channel_verification_sms(" 654321 "),
        "This message is from OneUptime. Your verification code is 654321"
    );
    assert_eq!(
        build_incoming_call_number_verification_sms(" 654321 "),
        "This message is from OneUptime. Your verification code for incoming call routing is 654321"
    );
    // A call says the code three times.
    let (plain_call, steps) = build_channel_verification_call("9876");
    let said: Vec<&str> = steps
        .iter()
        .filter_map(|step| match step {
            TwimlStep::Say { message } => Some(message.as_str()),
            _ => None,
        })
        .collect();
    let the_code = "Your verification code is 9  8  7  6";
    assert_eq!(
        said,
        [
            "This is a call from OneUptime.",
            the_code,
            the_code,
            the_code,
            "Thank you for using OneUptime. Good bye.",
        ]
    );
    assert_eq!(steps.last(), Some(&TwimlStep::Hangup));
    assert_eq!(plain_call, said.join(" "));

    // Why a code did not go out, in a whole sentence, also where the sender said nothing.
    for (reason, told) in [
        ("Mailbox unknown", "Mailbox unknown."),
        ("Refused!", "Refused!"),
        (
            "Internal Server Error",
            "The message service did not say why. Try again in a moment.",
        ),
        (
            " ",
            "The message service did not say why. Try again in a moment.",
        ),
    ] {
        assert_eq!(
            code_not_sent_message("+14155550100", reason),
            format!("The verification code was not sent to +14155550100. {told}")
        );
    }
    let empty_tg = build_telegram_verification_info("i1", "", None, false, None);
    assert!(empty_tg.deep_link_url.is_empty() && empty_tg.start_command.is_empty());

    let dt = Utc
        .with_ymd_and_hms(2026, 7, 4, 15, 45, 0)
        .single()
        .ok_or("bad dt")?;
    let ny = format_time_in_user_preference(dt, Some("America/New_York"), Some("12-hour"));
    assert!(ny.contains("America/New_York") && ny.contains("AM"), "{ny}");
    let fallback_tz = format_time_in_user_preference(dt, Some("Not/ATimezone"), None);
    assert!(fallback_tz.contains("15:45"), "{fallback_tz}");

    let folded = to_gsm7_message("«Café» — 2×3≤7 ≠ 8 → ← ↔ ⇒ ⇐ ⇔ © ® ™ ‼ ⁉ ¢ ‰ µ áçđêíłńóœŕśţúýźþ");
    assert!(
        folded.contains("Café") && folded.contains("(c)") && folded.contains("TM"),
        "{folded}"
    );
    let long_no_url = "B".repeat(520);
    let fitted_no_url = fit_notification_sms_for_sending(&long_no_url);
    assert!(fitted_no_url.len() <= 459 && fitted_no_url.ends_with("..."));

    Ok(())
}

async fn spawn_snpp_mock(script: &'static str) -> Result<u16, std::io::Error> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    tokio::spawn(async move {
        if let Ok((stream, _)) = listener.accept().await {
            let mut reader = BufReader::new(stream);
            match script {
                "bad_greeting" => {
                    let _ = reader.get_mut().write_all(b"421 busy\r\n").await;
                }
                "bad_login" => {
                    let _ = reader.get_mut().write_all(b"220 ready\r\n").await;
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await;
                    let _ = reader.get_mut().write_all(b"550 invalid login\r\n").await;
                }
                "bad_page" => {
                    let _ = reader.get_mut().write_all(b"220 ready\r\n").await;
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await;
                    let _ = reader.get_mut().write_all(b"550 unknown pager\r\n").await;
                }
                "level1_fallback" => {
                    let _ = reader.get_mut().write_all(b"220 ready\r\n").await;
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await; // LOGI
                    let _ = reader.get_mut().write_all(b"250 ok\r\n").await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // PAGE
                    let _ = reader.get_mut().write_all(b"250 ok\r\n").await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // DATA
                    let _ = reader
                        .get_mut()
                        .write_all(b"500 command unimplemented\r\n")
                        .await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // MESS fallback
                    let _ = reader.get_mut().write_all(b"250 ok\r\n").await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // SEND
                    let _ = reader.get_mut().write_all(b"250 868 Sent\r\n").await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // QUIT
                    let _ = reader.get_mut().write_all(b"221 bye\r\n").await;
                }
                "eof" => {
                    // Close immediately without greeting
                }
                "bad_send" => {
                    let _ = reader.get_mut().write_all(b"220 ready\r\n").await;
                    let mut line = String::new();
                    for _ in 0..2 {
                        line.clear();
                        let _ = reader.read_line(&mut line).await;
                        let _ = reader.get_mut().write_all(b"250 ok\r\n").await;
                    }
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // SEND
                    let _ = reader.get_mut().write_all(b"554 send failed\r\n").await;
                }
                _ => {
                    // Multi-line DATA 354 ok
                    let _ = reader.get_mut().write_all(b"220 ready\r\n").await;
                    let mut line = String::new();
                    let _ = reader.read_line(&mut line).await; // PAGE
                    let _ = reader.get_mut().write_all(b"250 ok\r\n").await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // DATA
                    let _ = reader.get_mut().write_all(b"354 enter data\r\n").await;
                    loop {
                        line.clear();
                        if reader.read_line(&mut line).await.unwrap_or(0) == 0 || line == ".\r\n" {
                            break;
                        }
                    }
                    let _ = reader
                        .get_mut()
                        .write_all(b"250 message accepted\r\n")
                        .await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // SEND
                    let _ = reader.get_mut().write_all(b"250 900 Queued\r\n").await;
                    line.clear();
                    let _ = reader.read_line(&mut line).await; // QUIT
                    let _ = reader.get_mut().write_all(b"221 bye\r\n").await;
                }
            }
        }
    });
    Ok(port)
}

#[tokio::test]
async fn smpp_snpp_and_alternative_providers_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let policy = localhost_ssrf_policy();

    // 1) SNPP TCP scenarios: level-1 fallback, multi-line DATA 354, bad greeting, bad login, bad page, bad send, EOF, empty pager
    let p_l1 = spawn_snpp_mock("level1_fallback").await?;
    let req_l1 = SnppSendRequest {
        host: "127.0.0.1".to_owned(),
        port: p_l1,
        use_tls: false,
        login_id: Some("ops".to_owned()),
        password: Some("secret-pw".to_owned()),
        pager_id: "5551234".to_owned(),
        message: "Line 1\nLine 2".to_owned(),
        use_multi_line_data: false,
        timeout: Duration::from_secs(2),
        custom_ca_pem: None,
        reject_unauthorized: true,
    };
    assert!(format!("{req_l1:?}").contains("[REDACTED]"));
    assert_eq!(send_snpp_page(&policy, &req_l1).await?.code, 250);

    let p_data = spawn_snpp_mock("data_354").await?;
    let req_data = SnppSendRequest {
        port: p_data,
        login_id: None,
        password: None,
        use_multi_line_data: true,
        message: "Line 1\n.dotline".to_owned(),
        ..req_l1.clone()
    };
    assert_eq!(send_snpp_page(&policy, &req_data).await?.code, 250);

    for (script, login, msg) in [
        ("bad_greeting", None, "hi"),
        ("bad_login", Some("ops"), "hi"),
        ("bad_page", None, "hi"),
        ("bad_send", None, "hi"),
        ("eof", None, "hi"),
    ] {
        let port = spawn_snpp_mock(script).await?;
        let req = SnppSendRequest {
            port,
            login_id: login.map(str::to_owned),
            password: None,
            message: msg.to_owned(),
            ..req_l1.clone()
        };
        assert!(
            send_snpp_page(&policy, &req).await.is_err(),
            "expected err for {script}"
        );
    }

    // TLS SNPP with rcgen custom CA PEM
    let mut ca_params = CertificateParams::new(vec!["SNPP Test CA".to_owned()])?;
    ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
    let ca_key = RcgenKeyPair::generate()?;
    let ca_issuer = CertifiedIssuer::self_signed(ca_params, ca_key)?;
    let ca_pem = ca_issuer.pem();
    let mut srv_params = CertificateParams::new(vec!["127.0.0.1".to_owned()])?;
    srv_params
        .distinguished_name
        .push(DnType::CommonName, "127.0.0.1");
    srv_params
        .subject_alt_names
        .push(SanType::IpAddress("127.0.0.1".parse()?));
    let srv_key = RcgenKeyPair::generate()?;
    let srv_cert = srv_params.signed_by(&srv_key, &ca_issuer)?;
    let cert_der = CertificateDer::from_pem_slice(srv_cert.pem().as_bytes())?;
    let key_der = PrivateKeyDer::from_pem_slice(srv_key.serialize_pem().as_bytes())?;
    let tls_cfg = ServerConfig::builder_with_provider(Arc::new(
        tokio_rustls::rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()?
    .with_no_client_auth()
    .with_single_cert(vec![cert_der], key_der)?;
    let acceptor = TlsAcceptor::from(Arc::new(tls_cfg));
    let tls_listener = TcpListener::bind("127.0.0.1:0").await?;
    let tls_port = tls_listener.local_addr()?.port();
    tokio::spawn(async move {
        if let Ok((tcp, _)) = tls_listener.accept().await {
            if let Ok(tls) = acceptor.accept(tcp).await {
                let mut reader = BufReader::new(tls);
                let _ = reader.get_mut().write_all(b"220 tls ready\r\n").await;
                let mut line = String::new();
                for _ in 0..3 {
                    line.clear();
                    let _ = reader.read_line(&mut line).await;
                    let _ = reader.get_mut().write_all(b"250 ok\r\n").await;
                }
                let _ = reader.read_line(&mut line).await;
                let _ = reader.get_mut().write_all(b"221 bye\r\n").await;
            }
        }
    });
    let tls_req = SnppSendRequest {
        port: tls_port,
        use_tls: true,
        login_id: None,
        password: None,
        message: "tls page".to_owned(),
        custom_ca_pem: Some(ca_pem),
        reject_unauthorized: true,
        ..req_l1.clone()
    };
    assert_eq!(send_snpp_page(&policy, &tls_req).await?.code, 250);

    // 2) SMPP PDU/TLV/TON-NPI/Validation + live PG StoreSmppReceipts
    let long_submit = encode_smpp_submit_sm_pdu(&SmppSubmitSmParams {
        sequence_number: 7,
        service_type: String::new(),
        source_addr_ton: 1,
        source_addr_npi: 1,
        source_addr: "15551112222".to_owned(),
        dest_addr_ton: 1,
        dest_addr_npi: 1,
        dest_addr: "15553334444".to_owned(),
        esm_class: 0,
        protocol_id: 0,
        priority_flag: 0,
        registered_delivery: 1,
        data_coding: 0,
        short_message: vec![b'X'; 260],
        tlvs: vec![SmppTlv {
            tag: 0x020C,
            value: vec![0, 1],
        }],
    });
    let decoded = decode_smpp_pdu(&long_submit)?;
    assert_eq!(decoded.sequence_number, 7);
    assert!(decode_smpp_pdu(&[0u8; 8]).is_err());
    assert!(decode_smpp_pdu(&[0, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]).is_err());
    let _unbind = encode_smpp_unbind_pdu(8);
    let _enq = encode_smpp_enquire_link_pdu(9);
    let tlvs = decode_smpp_tlvs(&[0x04, 0x24, 0x00, 0x02, b'O', b'K', 0x00, 0x01, 0x00, 0xFF]);
    assert_eq!(tlvs.get(&0x0424), Some(&vec![b'O', b'K']));
    assert_eq!(infer_address_ton_npi("", None, None), (String::new(), 0, 0));
    assert_eq!(
        infer_address_ton_npi("12345", None, None),
        ("12345".to_owned(), 0, 1)
    );
    assert_eq!(
        infer_address_ton_npi("+15551234567", None, None),
        ("15551234567".to_owned(), 1, 1)
    );
    assert_eq!(
        infer_address_ton_npi("OneUptimeAlerts", None, None),
        ("OneUptimeAl".to_owned(), 5, 0)
    );

    let base_smpp = SmppSendRequest {
        host: String::new(),
        port: 2775,
        use_tls: false,
        system_id: "sys".to_owned(),
        password: "pw".to_owned(),
        source_addr: "OneUptime".to_owned(),
        dest_addr: "+15551234567".to_owned(),
        message: "hi".to_owned(),
        settings: SmppSettings::default(),
        custom_ca_pem: None,
        reject_unauthorized: true,
    };
    assert!(format!("{base_smpp:?}").contains("[REDACTED]"));
    assert!(
        send_smpp_sms(&policy, &base_smpp, None, DeliveryConfig::Server)
            .await
            .is_err()
    );
    assert!(send_smpp_sms(
        &policy,
        &SmppSendRequest {
            host: "127.0.0.1".to_owned(),
            port: 0,
            ..base_smpp.clone()
        },
        None,
        DeliveryConfig::Server
    )
    .await
    .is_err());
    assert!(send_smpp_sms(
        &policy,
        &SmppSendRequest {
            host: "127.0.0.1".to_owned(),
            system_id: String::new(),
            ..base_smpp.clone()
        },
        None,
        DeliveryConfig::Server
    )
    .await
    .is_err());
    assert!(send_smpp_sms(
        &policy,
        &SmppSendRequest {
            host: "127.0.0.1".to_owned(),
            password: String::new(),
            ..base_smpp.clone()
        },
        None,
        DeliveryConfig::Server
    )
    .await
    .is_err());
    assert!(send_smpp_sms(
        &policy,
        &SmppSendRequest {
            host: "127.0.0.1".to_owned(),
            settings: SmppSettings {
                bind_mode: Some("bogus".to_owned()),
                ..SmppSettings::default()
            },
            ..base_smpp.clone()
        },
        None,
        DeliveryConfig::Server
    )
    .await
    .is_err());

    // Live PG `StoreSmppReceipts` & `apply_smpp_delivery_receipt`
    let project_id = insert_project(&pool, "SMPP Proj").await?;
    let sms_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SmsLog" ("_id", "projectId", "toNumber", "smsText", "status", "providerMessageId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, '+15551234567', 'Alert', 'Sent', 'smpp-msg-1', NOW(), NOW(), 1)"#,
    )
    .bind(sms_log_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let data_store: Arc<dyn NotificationDataStore> = Arc::new(PgNotificationDataStore::new(
        pool.clone(),
        Arc::clone(&service),
    ));
    let store_receipts = StoreSmppReceipts::new(Arc::clone(&data_store));
    assert!(format!("{store_receipts:?}").contains("StoreSmppReceipts"));
    assert!(
        !apply_smpp_delivery_receipt(
            data_store.as_ref(),
            &SmppDeliveryReceipt {
                message_id: "unknown-msg".to_owned(),
                stat: "DELIVRD".to_owned(),
                status: "Delivered",
                is_final: true,
                err: Some("000".to_owned()),
                raw_text: "id:unknown-msg stat:DELIVRD err:000".to_owned(),
            },
            DeliveryConfig::Server,
        )
        .await
    );
    store_receipts
        .receipt(
            SmppDeliveryReceipt {
                message_id: "smpp-msg-1".to_owned(),
                stat: "DELIVRD".to_owned(),
                status: "Delivered",
                is_final: true,
                err: Some("000".to_owned()),
                raw_text: "id:smpp-msg-1 stat:DELIVRD err:000".to_owned(),
            },
            DeliveryConfig::Project,
        )
        .await;
    let sms_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(sms_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(sms_status, "Delivered");

    // 3) Alternative providers helpers: Polly voices, SSML, TeXML, SSRF refusal
    for (lang, expected) in [
        ("de-DE", "VICKI"),
        ("fr", "LEA"),
        ("es", "LUCIA"),
        ("pt", "CAMILA"),
        ("it", "BIANCA"),
        ("nl", "LOTTE"),
        ("ja", "MIZUKI"),
        ("zh", "ZHIYU"),
        ("ko", "SEOYEON"),
        ("hi", "ADITI"),
        ("pl", "EWA"),
        ("ru", "TATYANA"),
        ("sv", "ASTRID"),
        ("da", "NAJA"),
        ("nb", "LIV"),
        ("tr", "FILIZ"),
        ("ar", "ZEINA"),
        ("en-US", "MATTHEW"),
    ] {
        assert_eq!(resolve_polly_voice_id(None, Some(lang)), expected);
    }
    assert_eq!(resolve_polly_voice_id(Some("joanna"), Some("de")), "JOANNA");
    assert_eq!(
        build_polly_ssml("   "),
        "<speak>OneUptime alert notification.</speak>"
    );
    assert!(build_polly_ssml("Line 1\nLine \"2\"").contains(r#"<break time="400ms"/>"#));
    let texml = build_telnyx_texml("Hello & bye", Some("alice"), Some("en-US"));
    assert!(texml.contains("Hello &amp; bye") && texml.contains("alice"));

    let strict_disp = AlternativeTelephonyDispatcher::new();
    let bad_proto_cfg = project_call_sms_config_to_alternative_config(&project_config(
        "HTTP Template",
        json!({ "url": "ftp://example.com/sms" }),
        &json!({}),
    ))
    .ok_or("no provider")?;
    let refused = strict_disp
        .dispatch(&bad_proto_cfg, "+15551234567", "hi", false)
        .await;
    assert!(
        matches!(&refused, Err(TelephonyError::Validation(why)) if why.contains("http:// or https://")),
        "{refused:?}"
    );

    Ok(())
}

#[tokio::test]
async fn gateway_and_all_alt_provider_callbacks_and_sms_call_send_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let project_id = insert_project(&pool, "Callbacks Proj").await?;
    let other_project_id = insert_project(&pool, "Other Callback Proj").await?;

    // Ed25519 keypair for Telnyx callback tests
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())?;
    let ed_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())?;
    let telnyx_pub_b64 = STANDARD.encode(ed_pair.public_key().as_ref());

    let gw_mock = FakeProvider::start(StatusCode::OK, r#"{"id":"gw-ext-1"}"#).await?;
    let gw_fail_mock = FakeProvider::start(StatusCode::INTERNAL_SERVER_ERROR, "down").await?;
    let alt_http_mock = FakeProvider::start(StatusCode::OK, r#"{"id":"alt-msg-1"}"#).await?;

    // Seed ProjectCallSMSConfig for project custom HTTP template & Sinch & AWS
    let custom_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig"
           ("_id", "projectId", "name", "slug", "providerType", "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'CustomHTTP', $3, 'CustomHttp', $4, '{"apiKey":"k1"}', NOW(), NOW(), 1)"#,
    )
    .bind(custom_cfg_id)
    .bind(project_id)
    .bind(format!("cfg-{}", custom_cfg_id.simple()))
    .bind(json!({ "url": format!("{}/send", alt_http_mock.base_url), "fromNumber": "+15550001111" }))
    .execute(&pool)
    .await?;

    // Seed SmsLog & CallLog rows for callbacks
    let insert_sms_log = |pid: Uuid, token: &'static str, prov_id: &'static str| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "SmsLog" ("_id", "projectId", "toNumber", "smsText", "status", "statusCallbackToken", "providerMessageId", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, '+15551234567', 'Alert', 'Sent', $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(id).bind(pid).bind(token).bind(prov_id)
            .execute(&pool).await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let insert_call_log = |pid: Uuid,
                           token: &'static str,
                           prov_id: &'static str,
                           call_data: Value| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "CallLog" ("_id", "projectId", "toNumber", "callData", "status", "statusCallbackToken", "providerCallId", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, '+15551234567', $3, 'Calling', $4, $5, NOW(), NOW(), 1)"#,
            )
            .bind(id).bind(pid).bind(call_data).bind(token).bind(prov_id)
            .execute(&pool).await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    let gw_sms = insert_sms_log(project_id, "tok-gw-sms", "gw-s1").await?;
    let gw_call = insert_call_log(project_id, "tok-gw-call", "gw-c1", json!({})).await?;
    let aws_sms = insert_sms_log(project_id, "tok-aws", "aws-m1").await?;
    let tx_sms = insert_sms_log(project_id, "tok-tx-s", "tx-s1").await?;
    let tx_call = insert_call_log(project_id, "tok-tx-c", "tx-c1", json!({})).await?;
    let vn_sms = insert_sms_log(project_id, "tok-vn-s", "vn-s1").await?;
    let vn_call = insert_call_log(project_id, "tok-vn-c", "vn-c1", json!({})).await?;
    let pl_sms = insert_sms_log(project_id, "tok-pl-s", "pl-s1").await?;
    let pl_call = insert_call_log(
        project_id,
        "tok-pl-c",
        "pl-c1",
        json!({ "steps": [{ "message": "Plivo spoken alert" }] }),
    )
    .await?;
    let az_sms = insert_sms_log(project_id, "tok-az-s", "az-m1").await?;
    let az_call = insert_call_log(project_id, "tok-az-c", "az-c1", json!({})).await?;
    let si_sms = insert_sms_log(project_id, "tok-si-s", "si-s1").await?;
    let si_call = insert_call_log(
        project_id,
        "tok-si-c",
        "sinch-call-1",
        json!({ "message": "Sinch spoken alert" }),
    )
    .await?;
    let sip_call = insert_call_log(project_id, "tok-sip-c", "sip-c1", json!({})).await?;
    let other_si_call =
        insert_call_log(other_project_id, "tok-si-o", "sinch-other", json!({})).await?;
    let _ = other_si_call;

    let sinch_secret_b64 = STANDARD.encode(b"sinch-app-secret-bytes");
    let make_state = |gw_url: String| {
        let mut gw_client = CallAndSmsGatewayClient::new(gw_url, "gw-shared-secret".to_owned());
        gw_client.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            gateway_client: Some(Arc::new(gw_client)),
            alternative_dispatcher: Arc::new(
                AlternativeTelephonyDispatcher::new().with_ssrf_policy(localhost_ssrf_policy()),
            ),
            alt_callback_secrets: AltProviderCallbackSecrets {
                aws_webhook_verify_tokens: vec!["aws-tok-1".to_owned()],
                telnyx_public_keys: vec![telnyx_pub_b64.clone()],
                vonage_signature_secrets: vec!["vonage-sec-1".to_owned()],
                plivo_auth_tokens: vec!["plivo-auth-1".to_owned()],
                azure_webhook_secrets: vec!["azure-sec-1".to_owned()],
                sinch_voice_apps: vec![SinchVoiceAppSecret {
                    application_key: "sinch-key-1".to_owned(),
                    application_secret: sinch_secret_b64.clone(),
                    project_id: Some(project_id.to_string()),
                }],
                sip_gateway_secrets: vec!["sip-sec-1".to_owned()],
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None)
    };
    let app = router(make_state(gw_mock.base_url.clone()));

    // 1) Gateway /send, /test, and /status-callback/{sms,call}
    assert_eq!(
        post_json(
            &app,
            "/call-and-sms-gateway/send",
            &json!({ "event": "sms", "id": "g1", "to": "+15551234567", "message": "hi" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json(
            &app,
            "/call-and-sms-gateway/test",
            &json!({ "event": "test", "id": "g2", "message": "ping" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json(&app, "/call-and-sms-gateway/send", &json!({ "bad": true }))
            .await?
            .status,
        StatusCode::BAD_REQUEST
    );
    let app_gw_fail = router(make_state(gw_fail_mock.base_url.clone()));
    assert_eq!(
        post_json(
            &app_gw_fail,
            "/call-and-sms-gateway/send",
            &json!({ "event": "sms", "id": "g3", "message": "hi" })
        )
        .await?
        .status,
        StatusCode::BAD_GATEWAY
    );

    // Invalid channel & bad sig -> 400 / 403
    assert_eq!(
        post_json(
            &app,
            "/call-and-sms-gateway/status-callback/fax/id/tok",
            &json!({})
        )
        .await?
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        post_json(
            &app,
            &format!("/call-and-sms-gateway/status-callback/sms/{gw_sms}/tok-gw-sms"),
            &json!({ "status": "delivered" })
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );

    let gw_sms_body =
        json!({ "status": "delivered", "statusMessage": "Delivered via GW" }).to_string();
    let gw_sms_sig = hmac_sha256_hex_prefixed("gw-shared-secret", gw_sms_body.as_bytes())?;
    let req = Request::builder()
        .method("POST")
        .uri(format!(
            "/call-and-sms-gateway/status-callback/sms/{gw_sms}/tok-gw-sms"
        ))
        .header("content-type", "application/json")
        .header("x-oneuptime-signature", gw_sms_sig)
        .body(Body::from(gw_sms_body))?;
    assert_eq!(send(&app, req).await?.status, StatusCode::OK);

    let gw_call_body = json!({ "status": "voicemail", "message": "Left VM" }).to_string();
    let gw_call_sig = hmac_sha256_hex_prefixed("gw-shared-secret", gw_call_body.as_bytes())?;
    let req = Request::builder()
        .method("POST")
        .uri(format!(
            "/call-and-sms-gateway/status-callback/call/{gw_call}/tok-gw-call"
        ))
        .header("content-type", "application/json")
        .header("x-oneuptime-signature", gw_call_sig)
        .body(Body::from(gw_call_body))?;
    assert_eq!(send(&app, req).await?.status, StatusCode::OK);

    // 2) AWS SMS callback (bad token 403, invalid SubscribeURL 403, valid DELIVERED)
    assert_eq!(
        post_json(&app, "/sms/aws-status-callback/wrong", &json!({}))
            .await?
            .status,
        StatusCode::FORBIDDEN
    );
    assert_eq!(post_json(&app, "/sms/aws-status-callback/aws-tok-1", &json!({ "Type": "SubscriptionConfirmation", "SubscribeURL": "http://evil.example/sub" })).await?.status, StatusCode::FORBIDDEN);
    assert_eq!(post_json(&app, "/sms/aws-status-callback/aws-tok-1", &json!({ "Message": json!({ "eventType": "TEXT_DELIVERED", "originationMessageId": "aws-m1" }).to_string() })).await?.status, StatusCode::OK);
    let aws_st: String = sqlx::query_scalar(r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#)
        .bind(aws_sms)
        .fetch_one(&pool)
        .await?;
    assert_eq!(aws_st, "Delivered");

    // 3) Telnyx SMS & Call callbacks (Ed25519 signed)
    let now_ts = Utc::now().timestamp().to_string();
    for (uri, body_val) in [
        (
            format!("/sms/telnyx-status-callback/{tx_sms}/tok-tx-s"),
            json!({ "data": { "payload": { "to": [{ "status": "delivered" }] } } }),
        ),
        (
            format!("/call/telnyx-status-callback/{tx_call}/tok-tx-c"),
            json!({ "data": { "event_type": "call.hangup" }, "AnsweredBy": "human" }),
        ),
    ] {
        let raw = body_val.to_string();
        let signed = format!("{now_ts}|{raw}");
        let sig_b64 = STANDARD.encode(ed_pair.sign(signed.as_bytes()).as_ref());
        let req = Request::builder()
            .method("POST")
            .uri(&uri)
            .header("content-type", "application/json")
            .header("telnyx-timestamp", &now_ts)
            .header("telnyx-signature-ed25519", sig_b64)
            .body(Body::from(raw))?;
        assert_eq!(send(&app, req).await?.status, StatusCode::OK);
    }

    // 4) Vonage SMS & Call callbacks (HS256 JWT signed)
    for (uri, body_val) in [
        (
            format!("/sms/vonage-status-callback/{vn_sms}/tok-vn-s"),
            json!({ "status": "delivered" }),
        ),
        (
            format!("/call/vonage-status-callback/{vn_call}/tok-vn-c"),
            json!({ "status": "completed" }),
        ),
    ] {
        let raw = body_val.to_string();
        let jwt = vonage_hs256_jwt("vonage-sec-1", raw.as_bytes());
        let req = Request::builder()
            .method("POST")
            .uri(&uri)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {jwt}"))
            .body(Body::from(raw))?;
        assert_eq!(send(&app, req).await?.status, StatusCode::OK);
    }

    // 5) Plivo SMS status, Call answer XML, Call status (Plivo v3 HMAC)
    for (uri, form_str, expect_xml) in [
        (
            format!("/sms/plivo-status-callback/{pl_sms}/tok-pl-s"),
            "Status=delivered",
            false,
        ),
        (
            format!("/call/plivo-answer/{pl_call}/tok-pl-c"),
            "CallUUID=u1",
            true,
        ),
        (
            format!("/call/plivo-status-callback/{pl_call}/tok-pl-c"),
            "CallStatus=completed&Machine=false",
            false,
        ),
    ] {
        let mut form: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (k, v) in url::form_urlencoded::parse(form_str.as_bytes()) {
            form.entry(k.into_owned()).or_default().push(v.into_owned());
        }
        let full_url = format!("{PUBLIC_BASE}{uri}");
        let sig = plivo_v3_sig("plivo-auth-1", &full_url, &form, "nonce123");
        let req = Request::builder()
            .method("POST")
            .uri(&uri)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-plivo-signature-v3", sig)
            .header("x-plivo-signature-v3-nonce", "nonce123")
            .body(Body::from(form_str))?;
        let r = send(&app, req).await?;
        assert_eq!(r.status, StatusCode::OK);
        if expect_xml {
            assert!(r.text().contains("Plivo spoken alert"));
        }
    }

    // 6) Azure ACS SMS & Call events (EventGrid validation + delivery + CreateCallFailed 486)
    let val_r = post_json(&app, "/sms/azure-acs-events/azure-sec-1", &json!([{ "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent", "data": { "validationCode": "VAL-9" } }])).await?;
    assert_eq!(val_r.json()?["validationResponse"], "VAL-9");
    assert_eq!(post_json(&app, "/sms/azure-acs-events/azure-sec-1", &json!([{ "eventType": "Microsoft.Communication.SMSDeliveryReportReceived", "data": { "messageId": "az-m1", "deliveryStatus": "Delivered" } }])).await?.status, StatusCode::OK);
    let _ = az_sms;
    assert_eq!(post_json(&app, &format!("/call/azure-acs-events/{az_call}/tok-az-c"), &json!([{ "type": "Microsoft.Communication.CreateCallFailed", "data": { "resultInformation": { "subCode": 486, "message": "Busy here" } } }])).await?.status, StatusCode::OK);

    // 7) Sinch SMS & Sinch Voice (ACE spoken SVAML + PIE + DICE + cross-project 403)
    assert_eq!(
        post_json(
            &app,
            &format!("/sms/sinch-status-callback/{si_sms}/tok-si-s"),
            &json!({ "status": "Delivered" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    let _ = si_call;
    for (body_val, expect_status) in [
        (
            json!({ "event": "ace", "callid": "sinch-call-1" }),
            StatusCode::OK,
        ),
        (
            json!({ "event": "pie", "callid": "sinch-call-1", "menuResult": { "value": "1" } }),
            StatusCode::OK,
        ),
        (
            json!({ "event": "dice", "callid": "sinch-call-1", "result": "ANSWERED", "reason": "CALLERHANGUP" }),
            StatusCode::OK,
        ),
        (
            json!({ "event": "ace", "callid": "sinch-other" }),
            StatusCode::FORBIDDEN,
        ),
    ] {
        let raw = body_val.to_string();
        let ts = Utc::now().to_rfc3339();
        let (auth_hdr, ts_hdr) = sign_sinch_voice_request(
            "POST",
            "/call/sinch-voice-callback",
            &raw,
            "application/json",
            "sinch-key-1",
            &sinch_secret_b64,
            &ts,
        )?;
        let req = Request::builder()
            .method("POST")
            .uri("/call/sinch-voice-callback")
            .header("content-type", "application/json")
            .header("x-timestamp", ts_hdr)
            .header("authorization", auth_hdr)
            .body(Body::from(raw))?;
        let r = send(&app, req).await?;
        assert_eq!(r.status, expect_status, "sinch event {body_val}");
    }

    // 8) SIP Voice Gateway callback (HMAC signed)
    let sip_body =
        json!({ "status": "answered", "sipStatusCode": 200, "dtmfDigit": "1" }).to_string();
    let sip_sig = hmac_sha256_hex_prefixed("sip-sec-1", sip_body.as_bytes())?;
    let req = Request::builder()
        .method("POST")
        .uri(format!("/call/sip-status-callback/{sip_call}/tok-sip-c"))
        .header("content-type", "application/json")
        .header("x-oneuptime-signature", sip_sig)
        .body(Body::from(sip_body))?;
    assert_eq!(send(&app, req).await?.status, StatusCode::OK);

    // 9) /sms/send & /call/make-call via project alternative provider & Node callRequest.data
    let sms_r = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15551234567",
            "message": "Server alert",
            "projectId": project_id.to_string(),
            "projectCallSmsConfigId": custom_cfg_id.to_string()
        }),
    )
    .await?;
    assert_eq!(sms_r.status, StatusCode::OK);

    let call_r = post_json(&app, "/call/make-call", &json!({
        "callRequest": {
            "to": "+15551234567",
            "data": [
                { "type": "Say", "sayMessage": "Alert fired" },
                { "type": "GatherInput", "introMessage": "Press 1", "responseUrl": "https://oneuptime.test/gather", "numDigits": 1, "timeoutInSeconds": 5 },
                { "type": "Hangup" }
            ]
        },
        "projectId": project_id.to_string(),
        "projectCallSmsConfigId": custom_cfg_id.to_string()
    })).await?;
    assert_eq!(call_r.status, StatusCode::OK);

    Ok(())
}

#[tokio::test]
async fn pg_call_keypad_incoming_call_and_telegram_routes_end_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = pg_service(&pool);
    let project_id = insert_project(&pool, "Keypad Incoming Proj").await?;
    let user_a = insert_user(&pool, "Alice OnCall", "alice-oc@example.test").await?;
    let user_b = insert_user(&pool, "Bob Backup", "bob-oc@example.test").await?;

    // 1) PgCallKeypadHandler across Incident, Alert, IncidentEpisode, AlertEpisode + pass-on
    let inc_c = Uuid::new_v4();
    let inc_a = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    for (sid, name, ord, is_c, is_a) in [
        (inc_c, "Created", 1_i16, true, false),
        (inc_a, "Ack", 2_i16, false, true),
    ] {
        sqlx::query(r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "isAcknowledgedState", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, '#f00', $5, $6, $7, NOW(), NOW(), 1)"#)
            .bind(sid).bind(project_id).bind(name).bind(format!("is-{}", sid.simple())).bind(ord).bind(is_c).bind(is_a)
            .execute(&pool).await?;
    }
    sqlx::query(r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Sev1', $3, '#f00', 1, NOW(), NOW(), 1)"#)
        .bind(inc_sev).bind(project_id).bind(format!("sev-{}", inc_sev.simple())).execute(&pool).await?;

    let alert_c = Uuid::new_v4();
    let alert_a = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    for (sid, name, ord, is_c, is_a) in [
        (alert_c, "Created", 1_i16, true, false),
        (alert_a, "Ack", 2_i16, false, true),
    ] {
        sqlx::query(r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState", "isAcknowledgedState", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, '#f00', $4, $5, $6, NOW(), NOW(), 1)"#)
            .bind(sid).bind(project_id).bind(name).bind(ord).bind(is_c).bind(is_a)
            .execute(&pool).await?;
    }
    sqlx::query(r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Sev1', $3, '#f00', 1, NOW(), NOW(), 1)"#)
        .bind(alert_sev).bind(project_id).bind(format!("asev-{}", alert_sev.simple())).execute(&pool).await?;

    let policy_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "acknowledgementTimeoutInMinutes", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Primary', $3, 15, NOW(), NOW(), 1)"#)
        .bind(policy_id).bind(project_id).bind(format!("pol-{}", policy_id.simple())).execute(&pool).await?;

    let incident_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Inc 1', $3, $4, $5, NOW(), NOW(), 1)"#)
        .bind(incident_id).bind(project_id).bind(format!("i-{}", incident_id.simple())).bind(inc_c).bind(inc_sev).execute(&pool).await?;
    let alert_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Alert 1', $3, $4, NOW(), NOW(), 1)"#)
        .bind(alert_id).bind(project_id).bind(alert_c).bind(alert_sev).execute(&pool).await?;
    let inc_ep_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "incidentSeverityId", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'IncEp 1', $3, $4, NOW(), NOW(), 1)"#)
        .bind(inc_ep_id).bind(project_id).bind(inc_c).bind(inc_sev).execute(&pool).await?;
    let alert_ep_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'AlertEp 1', $3, $4, NOW(), NOW(), 1)"#)
        .bind(alert_ep_id).bind(project_id).bind(alert_c).bind(alert_sev).execute(&pool).await?;

    let data_store: Arc<dyn NotificationDataStore> = Arc::new(PgNotificationDataStore::new(
        pool.clone(),
        Arc::clone(&service),
    ));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let replay_guard = Arc::new(CacheKeypadReplayGuard::new(cache, "kp-test:"));
    let keypad = PgCallKeypadHandler::new(pool.clone(), Arc::clone(&data_store), replay_guard);

    let make_timeline = |col: &'static str, rec_id: Uuid| {
        let pool = pool.clone();
        async move {
            let exec_id = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "OnCallDutyPolicyExecutionLog" ("_id", "projectId", "onCallDutyPolicyId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, 'Executing', 'Running', 'Incident Created', NOW(), NOW(), 1)"#)
                .bind(exec_id).bind(project_id).bind(policy_id).execute(&pool).await?;
            let exec_tl_id = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, 'Executing', 'Started', 'Incident Created', NOW(), NOW(), 1)"#)
                .bind(exec_tl_id).bind(project_id).bind(policy_id).bind(exec_id).execute(&pool).await?;
            let ulog_id = Uuid::new_v4();
            sqlx::query(r#"INSERT INTO "UserOnCallLog" ("_id", "projectId", "userId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, $5, $6, 'Executing', 'Paging', 'Incident Created', NOW(), NOW(), 1)"#)
                .bind(ulog_id).bind(project_id).bind(user_a).bind(policy_id).bind(exec_id).bind(exec_tl_id).execute(&pool).await?;
            let tl_id = Uuid::new_v4();
            let sql = format!(
                r#"INSERT INTO "UserOnCallLogTimeline" ("_id", "projectId", "userId", "onCallDutyPolicyId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId", "userNotificationLogId", "status", "statusMessage", "userNotificationEventType", "{col}", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, 'Sent', 'Called', 'Incident Created', $8, NOW(), NOW(), 1)"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(tl_id)
                .bind(project_id)
                .bind(user_a)
                .bind(policy_id)
                .bind(exec_id)
                .bind(exec_tl_id)
                .bind(ulog_id)
                .bind(rec_id)
                .execute(&pool)
                .await?;
            Ok::<Uuid, sqlx::Error>(tl_id)
        }
    };

    let tw_tok = "server-tw-token";
    let kp_secret = "keypad-signing-secret";
    let send_kp = |tl_id: Uuid, digit: &str, tok: &str| {
        let url = format!("{PUBLIC_BASE}/call/gather-input/{tl_id}?token={tok}");
        let mut form = BTreeMap::new();
        form.insert("Digits".to_owned(), vec![digit.to_owned()]);
        let sig = compute_twilio_signature(tw_tok, &url, &form);
        let mut headers = HeaderMap::new();
        if let Ok(v) = sig.parse() {
            headers.insert("x-twilio-signature", v);
        }
        KeypadPressRequest {
            item_id: tl_id.to_string(),
            query_params: vec![("token".to_owned(), tok.to_owned())],
            form_params: form,
            headers,
            original_url: url.clone(),
            signed_urls: vec![url],
            keypad_signing_secret: kp_secret.to_owned(),
            server_twilio_auth_token: Some(tw_tok.to_owned()),
        }
    };

    let mut keypad_answers = Map::new();
    keypad_answers.insert("default".to_owned(), json!({ "sayMessage": "Thank you." }));
    keypad_answers.insert(
        "1".to_owned(),
        json!({ "sayMessage": "Incident acknowledged." }),
    );
    keypad_answers.insert("2".to_owned(), json!({ "sayMessage": "Alert escalated." }));
    for (col, rec_id) in [
        ("triggeredByIncidentId", incident_id),
        ("triggeredByAlertId", alert_id),
        ("triggeredByIncidentEpisodeId", inc_ep_id),
        ("triggeredByAlertEpisodeId", alert_ep_id),
    ] {
        let tl_id = make_timeline(col, rec_id).await?;
        let tok = sign_on_call_keypad_token(
            kp_secret,
            &tl_id.to_string(),
            &keypad_answers,
            None,
            None,
            Utc::now(),
        )
        .ok_or("failed to sign keypad token")?;
        let resp = keypad.handle_keypad_press(send_kp(tl_id, "1", &tok)).await;
        assert_eq!(resp.status, StatusCode::OK, "body={}", resp.body);
        // Replay rejected with 403
        let replay = keypad.handle_keypad_press(send_kp(tl_id, "1", &tok)).await;
        assert_eq!(replay.status, StatusCode::FORBIDDEN);
    }

    // Verify Incident & Alert actually transitioned to Acknowledged state!
    let inc_st: Uuid =
        sqlx::query_scalar(r#"SELECT "currentIncidentStateId" FROM "Incident" WHERE "_id" = $1"#)
            .bind(incident_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(inc_st, inc_a);
    let al_st: Uuid =
        sqlx::query_scalar(r#"SELECT "currentAlertStateId" FROM "Alert" WHERE "_id" = $1"#)
            .bind(alert_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(al_st, alert_a);

    // DTMF "2" pass-on & wrong digit retry
    let tl_pass = make_timeline("triggeredByIncidentId", incident_id).await?;
    let prompt = CallKeypadPrompt {
        say_message: "Press 1 to acknowledge or 2 to escalate.".to_owned(),
        no_input_message: "No input received.".to_owned(),
        timeout_in_seconds: 5,
    };
    let tok_pass = sign_on_call_keypad_token(
        kp_secret,
        &tl_pass.to_string(),
        &keypad_answers,
        Some(&prompt),
        None,
        Utc::now(),
    )
    .ok_or("failed to sign pass keypad token")?;
    let wrong_r = keypad
        .handle_keypad_press(send_kp(tl_pass, "9", &tok_pass))
        .await;
    assert_eq!(wrong_r.status, StatusCode::OK);
    let pass_r = keypad
        .handle_keypad_press(send_kp(tl_pass, "2", &tok_pass))
        .await;
    assert_eq!(pass_r.status, StatusCode::OK);
    assert!(pass_r.body.contains("escalated"), "{}", pass_r.body);

    // 2) Incoming Call Policy webhook + dial-status (escalation -> repeat -> completed + missed-call owner email + query variant)
    let team_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'Oncall Team', $3, NOW(), NOW(), 1)"#)
        .bind(team_id).bind(project_id).bind(format!("tm-{}", team_id.simple())).execute(&pool).await?;
    for uid in [user_a, user_b] {
        sqlx::query(r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, true, NOW(), NOW(), 1)"#)
            .bind(Uuid::new_v4()).bind(project_id).bind(team_id).bind(uid).execute(&pool).await?;
    }
    let call_cfg_id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "providerType", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber", "createdAt", "updatedAt", "version") VALUES ($1, $2, 'TW', $3, 'Twilio', 'AC1', 'inc-tw-tok', '+15550009999', NOW(), NOW(), 1)"#)
        .bind(call_cfg_id).bind(project_id).bind(format!("tw-{}", call_cfg_id.simple())).execute(&pool).await?;
    let icp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy"
           ("_id", "projectId", "name", "slug", "projectCallSMSConfigId", "routingPhoneNumber", "isEnabled",
            "repeatPolicyIfNoOneAnswers", "repeatPolicyIfNoOneAnswersTimes", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Hotline', $3, $4, '+15550009999', true, true, 1, NOW(), NOW(), 1)"#,
    )
    .bind(icp_id).bind(project_id).bind(format!("icp-{}", icp_id.simple())).bind(call_cfg_id)
    .execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "IncomingCallPolicyOwnerUser" ("_id", "projectId", "incomingCallPolicyId", "userId", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#)
        .bind(Uuid::new_v4()).bind(project_id).bind(icp_id).bind(user_a).execute(&pool).await?;
    let rule1_id = Uuid::new_v4();
    let rule2_id = Uuid::new_v4();
    for (rid, ord, uid) in [(rule1_id, 1_i32, user_a), (rule2_id, 2_i32, user_b)] {
        sqlx::query(r#"INSERT INTO "IncomingCallPolicyEscalationRule" ("_id", "projectId", "incomingCallPolicyId", "name", "order", "userId", "escalateAfterSeconds", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, $5, $6, 20, NOW(), NOW(), 1)"#)
            .bind(rid).bind(project_id).bind(icp_id).bind(format!("Rule {ord}")).bind(ord).bind(uid).execute(&pool).await?;
        sqlx::query(r#"INSERT INTO "UserIncomingCallNumber" ("_id", "projectId", "userId", "phone", "verificationCode", "isVerified", "createdAt", "updatedAt", "version") VALUES ($1, $2, $3, $4, '123456', true, NOW(), NOW(), 1)"#)
            .bind(Uuid::new_v4()).bind(project_id).bind(uid).bind(format!("+1555999000{ord}")).execute(&pool).await?;
    }

    let auth_fix = TestAuthFixture::build()?;
    let tg_mock = FakeProvider::start(StatusCode::OK, r#"{"ok":true,"result":{"id":1,"is_bot":true,"first_name":"OU","username":"ou_test_bot","url":"https://oneuptime.test/notification/telegram/webhook"}}"#).await?;
    let sent_emails = Arc::new(Mutex::new(Vec::<EmailMessage>::new()));
    let mail_service = Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(&service))),
        Arc::new(Batch4MailTransports {
            sent: Arc::clone(&sent_emails),
        }),
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some(EmailServerType::Sendgrid.as_str().to_owned()),
                sendgrid_api_key: Some("SG.batch4-key".to_owned()),
                sendgrid_from_email: Some("noreply@oneuptime.test".to_owned()),
                sendgrid_from_name: Some("OneUptime".to_owned()),
                ..ServerEmailSettings::default()
            }),
            ..ServerEmailEnvironmentReading::default()
        },
        EmailRenderSettings::default(),
        PUBLIC_BASE.to_owned(),
    ));
    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_webhook_auth_token: Some("inc-tw-tok".to_owned()),
            mail_service: Some(mail_service),
            telegram_client: Some(Arc::new(TelegramClient::new(tg_mock.base_url.clone()))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth_fix.resolver) as Arc<dyn ou_base_api::AuthResolver>)
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );

    let post_tw = |uri: &str, params: &[(&str, &str)]| {
        let app = app.clone();
        let uri_owned = uri.to_owned();
        let mut form: BTreeMap<String, Vec<String>> = BTreeMap::new();
        let mut body_parts = Vec::new();
        for (k, v) in params {
            form.entry((*k).to_owned())
                .or_default()
                .push((*v).to_owned());
            body_parts.push(format!(
                "{}={}",
                url::form_urlencoded::byte_serialize(k.as_bytes()).collect::<String>(),
                url::form_urlencoded::byte_serialize(v.as_bytes()).collect::<String>()
            ));
        }
        let body_str = body_parts.join("&");
        let sig =
            compute_twilio_signature("inc-tw-tok", &format!("{PUBLIC_BASE}{uri_owned}"), &form);
        async move {
            let req = Request::builder()
                .method("POST")
                .uri(&uri_owned)
                .header("content-type", "application/x-www-form-urlencoded")
                .header("x-twilio-signature", sig)
                .body(Body::from(body_str))?;
            send(&app, req).await
        }
    };

    // Incoming call webhook creates IncomingCallLog + first item & dials rule 1
    let r_inc = post_tw(
        "/incoming-call/voice",
        &[
            ("CallSid", "CA111"),
            ("From", "+15557778888"),
            ("To", "+15550009999"),
        ],
    )
    .await?;
    assert_eq!(r_inc.status, StatusCode::OK, "body={}", r_inc.text());
    assert!(r_inc.text().contains("+15559990001"), "{}", r_inc.text());

    let (call_log_id, item1_id): (Uuid, Uuid) = sqlx::query_as(
        r#"SELECT "incomingCallLogId", "_id" FROM "IncomingCallLogItem" WHERE "incomingCallPolicyId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(icp_id)
    .fetch_one(&pool)
    .await?;

    // Dial-status busy on rule 1 -> escalates to rule 2!
    let r_d1 = post_tw(
        &format!("/incoming-call/dial-status/{call_log_id}/{item1_id}"),
        &[("DialCallStatus", "busy"), ("DialCallDuration", "0")],
    )
    .await?;
    assert_eq!(r_d1.status, StatusCode::OK);
    assert!(r_d1.text().contains("+15559990002"), "{}", r_d1.text());

    let item2_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncomingCallLogItem" WHERE "incomingCallLogId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(call_log_id)
    .fetch_one(&pool)
    .await?;

    // Dial-status no-answer on rule 2 -> repeats policy back to rule 1 (query variant!)
    let r_d2 = post_tw(
        &format!("/incoming-call/dial-status?callLogId={call_log_id}&callLogItemId={item2_id}"),
        &[("DialCallStatus", "no-answer"), ("DialCallDuration", "0")],
    )
    .await?;
    assert_eq!(r_d2.status, StatusCode::OK);
    assert!(r_d2.text().contains("+15559990001"), "{}", r_d2.text());

    let item3_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "IncomingCallLogItem" WHERE "incomingCallLogId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(call_log_id)
    .fetch_one(&pool)
    .await?;

    // Dial-status completed on repeated rule 1 -> marks IncomingCallLog Completed & sets answeredByUserId
    let r_d3 = post_tw(
        &format!("/incoming-call/dial-status/{call_log_id}/{item3_id}"),
        &[("DialCallStatus", "completed"), ("DialCallDuration", "42")],
    )
    .await?;
    assert_eq!(r_d3.status, StatusCode::OK);
    let final_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "IncomingCallLog" WHERE "_id" = $1"#)
            .bind(call_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(final_st, "Completed");

    // Idempotent call after ended_at is set -> hangs up cleanly
    let r_idem = post_tw(
        &format!("/incoming-call/dial-status/{call_log_id}/{item3_id}"),
        &[("DialCallStatus", "no-answer")],
    )
    .await?;
    assert_eq!(r_idem.status, StatusCode::OK);

    // Missing query params -> 400
    assert_eq!(
        post_tw("/incoming-call/dial-status", &[]).await?.status,
        StatusCode::BAD_REQUEST
    );

    // Exhaust repeat limit -> Missed Call owner email sent!
    let r_miss_start = post_tw(
        "/incoming-call/voice",
        &[
            ("CallSid", "CA222"),
            ("From", "+15557779999"),
            ("To", "+15550009999"),
        ],
    )
    .await?;
    assert_eq!(r_miss_start.status, StatusCode::OK);
    let (miss_log_id, mut miss_item_id): (Uuid, Uuid) = sqlx::query_as(
        r#"SELECT "incomingCallLogId", "_id" FROM "IncomingCallLogItem" WHERE "incomingCallPolicyId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(icp_id)
    .fetch_one(&pool)
    .await?;
    for _ in 0..4 {
        let r = post_tw(
            &format!("/incoming-call/dial-status/{miss_log_id}/{miss_item_id}"),
            &[("DialCallStatus", "no-answer"), ("DialCallDuration", "0")],
        )
        .await?;
        assert_eq!(r.status, StatusCode::OK);
        miss_item_id = sqlx::query_scalar(
            r#"SELECT "_id" FROM "IncomingCallLogItem" WHERE "incomingCallLogId" = $1 ORDER BY "createdAt" DESC LIMIT 1"#,
        )
        .bind(miss_log_id)
        .fetch_one(&pool)
        .await?;
    }
    let miss_st: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "IncomingCallLog" WHERE "_id" = $1"#)
            .bind(miss_log_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(miss_st, "NoAnswer");
    assert!(
        sent_emails
            .lock()
            .iter()
            .any(|m| m.subject.contains("Missed incoming call")),
        "expected missed-call owner email"
    );

    // 3) Telegram Master Admin routes: connect, verify-bot, register-webhook (create + rotate), webhook-info, test
    let ma_headers = auth_fix.master_admin_headers();
    let hdr_refs: Vec<(&str, &str)> = ma_headers.iter().map(|(k, v)| (*k, v.as_str())).collect();

    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/connect",
            &hdr_refs,
            &json!({ "botToken": "12345:AAtest" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(&app, "/telegram/verify-bot", &hdr_refs, &json!({}))
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/register-webhook",
            &hdr_refs,
            &json!({ "rotateSecret": true })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(&app, "/telegram/webhook-info", &hdr_refs, &json!({}))
            .await?
            .status,
        StatusCode::OK
    );
    assert_eq!(
        post_json_with_headers(
            &app,
            "/telegram/test",
            &hdr_refs,
            &json!({ "chatId": "999001" })
        )
        .await?
        .status,
        StatusCode::OK
    );

    Ok(())
}
