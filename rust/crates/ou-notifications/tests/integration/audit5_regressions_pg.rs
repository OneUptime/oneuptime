//! Audit Round 5 live PostgreSQL & HTTP regression suite for `ou-notifications`:
//! - `A5-T3-01` (#16830): Never fall back to global Twilio credentials on `/phone-number/*` or
//!   allow raw unowned `phoneNumberId` releases.
//! - `A5-T3-02` (#16831): Enforce `SsrfPolicy` (`allow_private_networks`) and redact upstream
//!   response bodies for `SipVoiceGateway` (`dispatch`, `test_sip_voice_gateway`, `/call/test`).
//! - `A5-T3-04` (#16833): Configure Twilio `VoiceUrl` in `/phone-number/assign-existing`,
//!   resolve project config in `/phone-number/internal/release`, and release only one number
//!   in `DELETE /phone-number/release/{policyId}`.
//! - `A5-T3-05` (#16834): Require Vonage `payload_hash` verification on POST incoming-call
//!   webhooks and isolate webhook authentication strictly to the policy's bound provider.
//! - `A5-T3-10` (#16839): Render full Handlebars templates with the complete Node variable map
//!   for custom templates and real `SubscriberIncidentCreated.hbs` /
//!   `SubscriberIncidentNoteCreated.hbs` templates for default templates in
//!   `/subscriber-notification-preview/{preview,send-test}`.
//! - `A5-T5-03` (#16862): Gate `PgEmailStore::saved_email_branding` and `product_logo_bytes`
//!   on an active White-Label license and immediately invalidate `MailService`'s branding cache
//!   when White-Label eligibility changes.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::Path;
use axum::http::{header, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::{EmailStore, PgEmailStore};
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::router::{
    AltProviderCallbackSecrets, NotificationDataStore, NotificationRouterState,
    PgIncomingCallStore, PgNotificationDataStore,
};
use ou_notifications::voice_sms::{
    compute_twilio_signature, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    TelephonyError, TelephonyProviderKind, TwilioClient,
};
use parking_lot::Mutex;
use serde_json::{json, Map};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

use crate::router_support::{
    delete_with_headers, post_json, post_json_with_headers, router, send, serve,
    RecordingMailTransport, TestAuthFixture, TestResult,
};

const PUBLIC_BASE: &str = "https://oneuptime.test";

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "audit5-notifications-enc-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

#[derive(Debug)]
struct SharedRecordingTransport(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransport for SharedRecordingTransport {
    fn provider_name(&self) -> &'static str {
        "SharedRecording"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[derive(Debug)]
struct RecordingTransports(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransports for RecordingTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(SharedRecordingTransport(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(SharedRecordingTransport(Arc::clone(&self.0)))
    }
}

fn make_mail_service(
    store: Arc<dyn EmailStore>,
    recording: Arc<RecordingMailTransport>,
) -> Arc<MailService> {
    Arc::new(MailService::new(
        store,
        Arc::new(RecordingTransports(recording)),
        ServerEmailEnvironmentReading {
            is_set: true,
            server_type: Some(EmailServerType::Sendgrid),
            settings: Some(ServerEmailSettings {
                email_server_type: Some(EmailServerType::Sendgrid.as_str().to_owned()),
                sendgrid_api_key: Some("SG.a5-test-key".to_owned()),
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

async fn seed_project_and_owner(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    email: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'A5 Project', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("a5-p-{}", project_id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" (
               "_id", "name", "email", "isEmailVerified", "slug", "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'A5 Owner', $2, TRUE, $3, NOW(), NOW(), 1)"#,
    )
    .bind(user_id)
    .bind(email)
    .bind(format!("a5-u-{}", user_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

fn sign_vonage_hs256_jwt(
    secret: &str,
    raw_body: &[u8],
) -> Result<String, Box<dyn std::error::Error>> {
    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_hash = hex::encode(Sha256::digest(raw_body));
    let claims = json!({
        "iat": Utc::now().timestamp(),
        "exp": Utc::now().timestamp() + 300,
        "payload_hash": payload_hash,
    });
    let payload_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{payload_b64}");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes())?;
    mac.update(signing_input.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("Bearer {signing_input}.{sig_b64}"))
}

#[tokio::test]
async fn a5_t3_01_and_04_phone_number_strict_project_config_voice_url_and_single_release_pg(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::parse_str(&auth.project_id)?;
    let owner_id = Uuid::parse_str(&auth.owner_user_id)?;
    seed_project_and_owner(&pool, project_id, owner_id, "owner-a5-pn@example.test").await?;

    // Global mock Twilio server — MUST receive ZERO requests throughout the entire test!
    let global_hits = Arc::new(AtomicUsize::new(0));
    let global_hits_c = Arc::clone(&global_hits);
    let global_twilio_base = serve(Router::new().fallback(any(move || {
        let hits = Arc::clone(&global_hits_c);
        async move {
            hits.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
        }
    })))
    .await?;

    // Project mock Twilio server recording assign-existing updates and DELETE releases.
    let assign_updates: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let project_deletes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let assign_updates_c = Arc::clone(&assign_updates);
    let project_deletes_c = Arc::clone(&project_deletes);
    let project_twilio_app = Router::new().route(
        "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers/{pn_sid}",
        post({
            let updates = Arc::clone(&assign_updates_c);
            move |Path((_sid, pn_sid)): Path<(String, String)>, body: String| {
                let updates = Arc::clone(&updates);
                async move {
                    let clean_sid = pn_sid.trim_end_matches(".json").to_owned();
                    if clean_sid == "PN_UNKNOWN_404" {
                        return (
                            StatusCode::NOT_FOUND,
                            Json(json!({ "message": "not found" })),
                        )
                            .into_response();
                    }
                    updates.lock().push((clean_sid.clone(), body));
                    let phone = match clean_sid.as_str() {
                        "PN_ASSIGN_A5" => "+14155550101",
                        "PN_FIRST_A5" => "+14155550102",
                        "PN_SECOND_A5" => "+14155550103",
                        _ => "+14155550199",
                    };
                    (
                        StatusCode::OK,
                        Json(json!({
                            "sid": clean_sid,
                            "phone_number": phone,
                            "friendly_name": "Project Line"
                        })),
                    )
                        .into_response()
                }
            }
        })
        .delete({
            let deletes = Arc::clone(&project_deletes_c);
            move |Path((_sid, pn_sid)): Path<(String, String)>| {
                let deletes = Arc::clone(&deletes);
                async move {
                    deletes
                        .lock()
                        .push(pn_sid.trim_end_matches(".json").to_owned());
                    StatusCode::NO_CONTENT.into_response()
                }
            }
        }),
    );
    let project_twilio_base = serve(project_twilio_app).await?;

    // Seed GlobalConfig with global Twilio creds too (to verify DB fallback is also gone).
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'AC_GLOBAL_SERVER', 'global-tok', '+15550009999', NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "twilioAccountSID" = EXCLUDED."twilioAccountSID",
               "twilioAuthToken" = EXCLUDED."twilioAuthToken""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    // Seed 3 project configs: valid Twilio, non-Twilio (Telnyx), and empty-creds Twilio.
    let twilio_cfg_id = Uuid::new_v4();
    let telnyx_cfg_id = Uuid::new_v4();
    let empty_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Project Twilio', $3, 'Twilio', 'AC_PROJ_A5', 'proj-tok', '+14155550000', NOW(), NOW(), 1)"#,
    )
    .bind(twilio_cfg_id)
    .bind(project_id)
    .bind(format!("tw-{}", twilio_cfg_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Project Telnyx', $3, 'Telnyx', NOW(), NOW(), 1)"#,
    )
    .bind(telnyx_cfg_id)
    .bind(project_id)
    .bind(format!("tn-{}", telnyx_cfg_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Empty Twilio', $3, 'Twilio', NOW(), NOW(), 1)"#,
    )
    .bind(empty_cfg_id)
    .bind(project_id)
    .bind(format!("em-{}", empty_cfg_id.simple()))
    .execute(&pool)
    .await?;

    // Seed two policies: one bound to project Twilio, one with NULL projectCallSMSConfigId.
    let policy_ok_id = Uuid::new_v4();
    let policy_no_cfg_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "projectCallSMSConfigId", "isEnabled",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Bound Policy', $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(policy_ok_id)
    .bind(project_id)
    .bind(format!("pol-ok-{}", policy_ok_id.simple()))
    .bind(twilio_cfg_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "projectCallSMSConfigId", "isEnabled",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Unbound Policy', $3, NULL, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(policy_no_cfg_id)
    .bind(project_id)
    .bind(format!("pol-no-{}", policy_no_cfg_id.simple()))
    .execute(&pool)
    .await?;

    let svc = pg_service(&pool);
    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            twilio_api_base_url_override: Some(project_twilio_base),
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC_GLOBAL_STATE",
                "global-state-tok",
                "+15550008888",
                Some(global_twilio_base),
            ))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), Arc::clone(&svc), None),
    );
    let owner_hdrs = auth.owner_headers();
    let owner_refs: Vec<(&str, &str)> = owner_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

    // A5-T3-01: search / list-owned NEVER fall back to global Twilio when config is missing, non-Twilio, or empty.
    for path in ["/phone-number/search", "/phone-number/list-owned"] {
        for body in [
            json!({ "countryCode": "US" }),
            json!({ "projectCallSMSConfigId": telnyx_cfg_id, "countryCode": "US" }),
            json!({ "projectCallSMSConfigId": empty_cfg_id, "countryCode": "US" }),
        ] {
            let reply = post_json_with_headers(&app, path, &owner_refs, &body).await?;
            assert_eq!(
                reply.status,
                StatusCode::BAD_REQUEST,
                "{path} with {body} must reject without global fallback: {}",
                reply.text()
            );
        }
    }

    // A5-T3-01: purchase on a policy with NULL projectCallSMSConfigId MUST fail before Twilio.
    let purchase_no_cfg = post_json_with_headers(
        &app,
        "/phone-number/purchase",
        &owner_refs,
        &json!({
            "incomingCallPolicyId": policy_no_cfg_id,
            "phoneNumber": "+14155550199"
        }),
    )
    .await?;
    assert_eq!(purchase_no_cfg.status, StatusCode::BAD_REQUEST);

    // A5-T3-01: POST /phone-number/release MUST reject arbitrary raw phoneNumberId without policy.
    let raw_release = post_json_with_headers(
        &app,
        "/phone-number/release",
        &owner_refs,
        &json!({ "phoneNumberId": "PN_GLOBAL_VICTIM" }),
    )
    .await?;
    assert_eq!(raw_release.status, StatusCode::BAD_REQUEST);

    // A5-T3-04: assign-existing calls project Twilio POST IncomingPhoneNumbers/{sid}.json with VoiceUrl + VoiceMethod=POST.
    let assign_404 = post_json_with_headers(
        &app,
        "/phone-number/assign-existing",
        &owner_refs,
        &json!({
            "incomingCallPolicyId": policy_ok_id,
            "phoneNumber": "+14155550101",
            "phoneNumberId": "PN_UNKNOWN_404"
        }),
    )
    .await?;
    assert_ne!(assign_404.status, StatusCode::OK);
    let rows_after_404: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "IncomingCallPolicyPhoneNumber" WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_ok_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        rows_after_404, 0,
        "failed Twilio assign must persist 0 rows"
    );

    let assign_ok = post_json_with_headers(
        &app,
        "/phone-number/assign-existing",
        &owner_refs,
        &json!({
            "incomingCallPolicyId": policy_ok_id,
            "phoneNumber": "+14155559999",
            "phoneNumberId": "PN_ASSIGN_A5"
        }),
    )
    .await?;
    assert_eq!(assign_ok.status, StatusCode::OK, "{}", assign_ok.text());
    assert_eq!(assign_ok.json()?["phoneNumber"], "+14155550101");
    {
        let updates = assign_updates.lock();
        assert_eq!(updates.len(), 1);
        assert_eq!(updates[0].0, "PN_ASSIGN_A5");
        let form: BTreeMap<String, String> = url::form_urlencoded::parse(updates[0].1.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(
            form.get("VoiceUrl").map(String::as_str),
            Some("https://oneuptime.test/notification/incoming-call/voice")
        );
        assert_eq!(form.get("VoiceMethod").map(String::as_str), Some("POST"));
    }

    // A5-T3-04: DELETE /phone-number/release/{policyId} releases ONLY ONE (oldest) child number when multiple exist.
    let assign_second = post_json_with_headers(
        &app,
        "/phone-number/assign-existing",
        &owner_refs,
        &json!({
            "incomingCallPolicyId": policy_ok_id,
            "phoneNumber": "+14155550103",
            "phoneNumberId": "PN_SECOND_A5"
        }),
    )
    .await?;
    assert_eq!(assign_second.status, StatusCode::OK);
    let del_one = delete_with_headers(
        &app,
        &format!("/phone-number/release/{policy_ok_id}"),
        &owner_refs,
    )
    .await?;
    assert_eq!(del_one.status, StatusCode::OK, "{}", del_one.text());
    let remaining_sids: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "callProviderPhoneNumberId" FROM "IncomingCallPolicyPhoneNumber" WHERE "incomingCallPolicyId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(policy_ok_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        remaining_sids,
        vec![Some("PN_SECOND_A5".to_owned())],
        "DELETE /phone-number/release/{{policyId}} must release only one number, not all"
    );

    // A5-T3-04: POST /phone-number/internal/release resolves project config (accepting callProviderPhoneNumberId)
    // and treats non-Twilio/deleted configs as idempotent 200 without ever calling global Twilio.
    let int_missing_cfg = post_json(
        &app,
        "/phone-number/internal/release",
        &json!({ "callProviderPhoneNumberId": "PN_INT_NO_CFG" }),
    )
    .await?;
    assert_eq!(int_missing_cfg.status, StatusCode::BAD_REQUEST);

    let int_ok = post_json(
        &app,
        "/phone-number/internal/release",
        &json!({
            "callProviderPhoneNumberId": "PN_INTERNAL_A5",
            "projectCallSMSConfigId": twilio_cfg_id
        }),
    )
    .await?;
    assert_eq!(int_ok.status, StatusCode::OK, "{}", int_ok.text());
    assert!(project_deletes
        .lock()
        .contains(&"PN_INTERNAL_A5".to_owned()));

    let int_non_twilio = post_json(
        &app,
        "/phone-number/internal/release",
        &json!({
            "callProviderPhoneNumberId": "PN_NON_TW",
            "projectCallSMSConfigId": telnyx_cfg_id
        }),
    )
    .await?;
    assert_eq!(int_non_twilio.status, StatusCode::OK);

    assert_eq!(
        global_hits.load(Ordering::SeqCst),
        0,
        "global server Twilio client must NEVER be called by any /phone-number/* route"
    );
    Ok(())
}

#[tokio::test]
async fn a5_t3_02_sip_voice_gateway_ssrf_private_policy_and_error_redaction_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::parse_str(&auth.project_id)?;
    let owner_id = Uuid::parse_str(&auth.owner_user_id)?;
    seed_project_and_owner(&pool, project_id, owner_id, "owner-a5-sip@example.test").await?;

    // 1. Default dispatcher (allow_private_networks = false) blocks RFC1918/CGNAT/ULA on both
    //    `dispatch` and `test_sip_voice_gateway`.
    let default_dispatcher = AlternativeTelephonyDispatcher::new();
    for target in [
        "http://10.0.0.10:3500",
        "http://172.16.0.5:3500",
        "http://192.168.1.20:3500",
        "http://100.64.0.9:3500",
        "http://[fd00::1]:3500",
    ] {
        let cfg = AlternativeProviderConfig {
            kind: TelephonyProviderKind::SipVoiceGateway,
            base_url: target.to_owned(),
            api_secret: Some("gw-secret".to_owned()),
            from: "+14155550100".to_owned(),
            ..AlternativeProviderConfig::default()
        };
        let call_res = default_dispatcher
            .dispatch(&cfg, "+14155550199", "Alert", true)
            .await;
        assert!(
            matches!(&call_res, Err(TelephonyError::Validation(m)) if m.contains("SSRF")),
            "dispatch must SSRF-block SipVoiceGateway -> {target}, got {call_res:?}"
        );
        let test_res = default_dispatcher.test_sip_voice_gateway(&cfg).await;
        assert!(
            matches!(&test_res, Err(TelephonyError::Validation(m)) if m.contains("SSRF")),
            "test_sip_voice_gateway must SSRF-block {target}, got {test_res:?}"
        );
    }

    // 2. When private networks ARE explicitly allowlisted, upstream 502 error bodies MUST be
    //    redacted in `dispatch`, `test_sip_voice_gateway`, and `POST /call/test`.
    let leaked_secret =
        "INTERNAL_K8S_SECRET_DB_DSN=postgres://admin:supersecret@10.0.0.9:5432/prod";
    let leaked_c = leaked_secret.to_owned();
    let fake_gw = serve(Router::new().fallback(any(move || {
        let body = leaked_c.clone();
        async move { (StatusCode::BAD_GATEWAY, body).into_response() }
    })))
    .await?;

    let allow_local = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let local_dispatcher =
        AlternativeTelephonyDispatcher::new().with_ssrf_policy(allow_local.clone());
    let cfg = AlternativeProviderConfig {
        kind: TelephonyProviderKind::SipVoiceGateway,
        base_url: fake_gw.clone(),
        api_secret: Some("gw-secret".to_owned()),
        from: "+14155550100".to_owned(),
        ..AlternativeProviderConfig::default()
    };
    let disp_err = local_dispatcher
        .dispatch(&cfg, "+14155550199", "Alert", true)
        .await;
    match disp_err {
        Err(TelephonyError::Provider {
            status_code,
            message,
            ..
        }) => {
            assert_eq!(status_code, 502);
            assert!(
                !message.contains("INTERNAL_K8S_SECRET_DB_DSN") && !message.contains("supersecret"),
                "SipVoiceGateway dispatch leaked upstream body: {message}"
            );
        }
        other => return Err(format!("expected Provider error, got {other:?}").into()),
    }
    let test_gw = local_dispatcher.test_sip_voice_gateway(&cfg).await;
    match test_gw {
        Err(TelephonyError::Provider {
            status_code,
            message,
            ..
        }) => {
            assert_eq!(status_code, 502);
            assert!(
                !message.contains("INTERNAL_K8S_SECRET_DB_DSN") && !message.contains("supersecret"),
                "test_sip_voice_gateway leaked upstream body: {message}"
            );
        }
        other => return Err(format!("expected Provider error, got {other:?}").into()),
    }

    // 3. End-to-end POST /call/test via live PG ProjectCallSMSConfig must not reflect upstream body.
    let cfg_id = Uuid::new_v4();
    let svc = pg_service(&pool);
    let enc_secrets = ou_crypto::encrypt(
        &json!({ "apiKey": "gw-secret" }).to_string(),
        "audit5-notifications-enc-secret",
    );
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'SIP GW', $3, 'SipVoiceGateway', 'Calls and SMS', $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(cfg_id)
    .bind(project_id)
    .bind(format!("sip-{}", cfg_id.simple()))
    .bind(json!({ "gatewayUrl": fake_gw, "fromNumber": "+14155550100" }))
    .bind(enc_secrets)
    .execute(&pool)
    .await?;

    let app = router(
        NotificationRouterState {
            alternative_dispatcher: Arc::new(
                AlternativeTelephonyDispatcher::new().with_ssrf_policy(allow_local),
            ),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), Arc::clone(&svc), None),
    );
    let owner_hdrs = auth.owner_headers();
    let owner_refs: Vec<(&str, &str)> = owner_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

    let call_test = post_json_with_headers(
        &app,
        "/call/test",
        &owner_refs,
        &json!({
            "callSMSConfigId": cfg_id,
            "toPhone": "+14155550199"
        }),
    )
    .await?;
    assert_eq!(call_test.status, StatusCode::BAD_REQUEST);
    let err_body = call_test.text();
    assert!(
        !err_body.contains("INTERNAL_K8S_SECRET_DB_DSN") && !err_body.contains("supersecret"),
        "/call/test reflected raw upstream body: {err_body}"
    );
    Ok(())
}

#[tokio::test]
async fn a5_t3_05_incoming_call_vonage_payload_hash_and_provider_isolation_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    seed_project_and_owner(&pool, project_id, user_id, "owner-a5-ic@example.test").await?;
    let svc = pg_service(&pool);

    let vonage_secret = "vonage-sig-secret-a5-test";
    let twilio_token = "twilio-auth-token-a5-test";
    let sip_secret = "sip-global-secret-a5-test";

    let vonage_cfg_id = Uuid::new_v4();
    let twilio_cfg_id = Uuid::new_v4();
    let enc_vonage_secrets = ou_crypto::encrypt(
        &json!({ "signatureSecret": vonage_secret }).to_string(),
        "audit5-notifications-enc-secret",
    );
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "providerConfig", "providerSecrets", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Vonage Cfg', $3, 'Vonage', 'Calls and SMS', $4, $5, NOW(), NOW(), 1)"#,
    )
    .bind(vonage_cfg_id)
    .bind(project_id)
    .bind(format!("von-{}", vonage_cfg_id.simple()))
    .bind(json!({ "fromNumber": "+14155550201" }))
    .bind(enc_vonage_secrets)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectCallSMSConfig" (
               "_id", "projectId", "name", "slug", "providerType", "usedFor",
               "twilioAccountSID", "twilioAuthToken", "twilioPrimaryPhoneNumber",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Twilio Cfg', $3, 'Twilio', 'Calls and SMS', 'AC_IC_A5', $4, '+14155550202', NOW(), NOW(), 1)"#,
    )
    .bind(twilio_cfg_id)
    .bind(project_id)
    .bind(format!("tw-{}", twilio_cfg_id.simple()))
    .bind(twilio_token)
    .execute(&pool)
    .await?;

    let vonage_policy_id = Uuid::new_v4();
    let twilio_policy_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "projectCallSMSConfigId",
               "routingPhoneNumber", "isEnabled", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Vonage Policy', $3, $4, '+14155550201', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(vonage_policy_id)
    .bind(project_id)
    .bind(format!("vp-{}", vonage_policy_id.simple()))
    .bind(vonage_cfg_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy" (
               "_id", "projectId", "name", "slug", "projectCallSMSConfigId",
               "routingPhoneNumber", "isEnabled", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Twilio Policy', $3, $4, '+14155550202', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(twilio_policy_id)
    .bind(project_id)
    .bind(format!("tp-{}", twilio_policy_id.simple()))
    .bind(twilio_cfg_id)
    .execute(&pool)
    .await?;

    let pg_data_store = Arc::new(PgNotificationDataStore::new(pool.clone(), Arc::clone(&svc)));
    let app = router(NotificationRouterState {
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        alt_callback_secrets: AltProviderCallbackSecrets {
            vonage_signature_secrets: vec![vonage_secret.to_owned()],
            sip_gateway_secrets: vec![sip_secret.to_owned()],
            ..AltProviderCallbackSecrets::default()
        },
        incoming_call_store: Some(Arc::new(PgIncomingCallStore::new(
            pool.clone(),
            Arc::clone(&pg_data_store) as Arc<dyn NotificationDataStore>,
        ))),
        data_store: Some(pg_data_store),
        ..NotificationRouterState::default()
    });

    // 1. Vonage webhook with valid JWT + matching payload_hash -> 200 OK (NCCO).
    let orig_body = br#"{"to":"+14155550201","from":"+14155550999","uuid":"vonage-call-1"}"#;
    let valid_jwt = sign_vonage_hs256_jwt(vonage_secret, orig_body)?;
    let ok_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/incoming-call/voice")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &valid_jwt)
            .body(Body::from(orig_body.as_slice()))?,
    )
    .await?;
    assert_eq!(ok_resp.status, StatusCode::OK, "{}", ok_resp.text());

    // 2. Replaying the SAME Vonage JWT with a tampered body MUST be rejected with 403!
    let tampered_body =
        br#"{"to":"+14155550201","from":"+14155550666","uuid":"vonage-call-tampered"}"#;
    let tampered_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/incoming-call/voice")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &valid_jwt)
            .body(Body::from(tampered_body.as_slice()))?,
    )
    .await?;
    assert_eq!(
        tampered_resp.status,
        StatusCode::FORBIDDEN,
        "tampered Vonage POST body must fail payload_hash check: {}",
        tampered_resp.text()
    );

    // 3. Bound provider isolation: Twilio-bound policy MUST reject a valid Vonage JWT and
    //    MUST reject a valid SipVoiceGateway bearer secret from global alt_callback_secrets!
    let cross_vonage_body =
        br#"{"to":"+14155550202","from":"+14155550999","uuid":"cross-provider-1"}"#;
    let cross_vonage_jwt = sign_vonage_hs256_jwt(vonage_secret, cross_vonage_body)?;
    let cross_resp_1 = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/incoming-call/voice")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::AUTHORIZATION, &cross_vonage_jwt)
            .body(Body::from(cross_vonage_body.as_slice()))?,
    )
    .await?;
    assert_eq!(
        cross_resp_1.status,
        StatusCode::FORBIDDEN,
        "Twilio-bound policy must reject Vonage JWT: {}",
        cross_resp_1.text()
    );

    let cross_resp_2 = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/incoming-call/voice")
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-oneuptime-gateway-secret", sip_secret)
            .body(Body::from(cross_vonage_body.as_slice()))?,
    )
    .await?;
    assert_eq!(
        cross_resp_2.status,
        StatusCode::FORBIDDEN,
        "Twilio-bound policy must reject SipVoiceGateway secret: {}",
        cross_resp_2.text()
    );

    // 4. Conversely, Vonage-bound policy MUST reject a valid Twilio X-Twilio-Signature!
    let mut twilio_params = BTreeMap::new();
    twilio_params.insert("To".to_owned(), vec!["+14155550201".to_owned()]);
    twilio_params.insert("From".to_owned(), vec!["+14155550999".to_owned()]);
    twilio_params.insert("CallSid".to_owned(), vec!["CA_CROSS_1".to_owned()]);
    let twilio_sig = compute_twilio_signature(
        twilio_token,
        &format!("{PUBLIC_BASE}/notification/incoming-call/voice"),
        &twilio_params,
    );
    let cross_resp_3 = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/incoming-call/voice")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-twilio-signature", &twilio_sig)
            .body(Body::from(
                "To=%2B14155550201&From=%2B14155550999&CallSid=CA_CROSS_1",
            ))?,
    )
    .await?;
    assert_eq!(
        cross_resp_3.status,
        StatusCode::FORBIDDEN,
        "Vonage-bound policy must reject Twilio signature: {}",
        cross_resp_3.text()
    );
    Ok(())
}

#[tokio::test]
async fn a5_t3_10_subscriber_preview_full_handlebars_and_default_hbs_templates_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let auth = TestAuthFixture::build()?;
    let project_id = Uuid::parse_str(&auth.project_id)?;
    let owner_id = Uuid::parse_str(&auth.owner_user_id)?;
    seed_project_and_owner(&pool, project_id, owner_id, "owner-a5-prev@example.test").await?;

    // Seed severity, state, label, custom field, monitor, SMTP config, and 2 status pages.
    let sev_id = Uuid::new_v4();
    let state_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    let cf_id = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();
    let smtp_id = Uuid::new_v4();
    let sp_custom_id = Uuid::new_v4();
    let sp_default_id = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Critical', $3, '#e11d48', 1, NOW(), NOW(), 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .bind(format!("sev-{}", sev_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Investigating', $3, '#f59e0b', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(state_id)
    .bind(project_id)
    .bind(format!("st-{}", state_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Payments', $3, '#2563eb', NOW(), NOW(), 1)"#,
    )
    .bind(label_id)
    .bind(project_id)
    .bind(format!("lbl-{}", label_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentCustomField" (
               "_id", "projectId", "name", "variableKey", "customFieldType",
               "includeInSubscriberNotifications", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Region', 'region', 'Text', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(cf_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    let monitor_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority", "isOperationalState", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Operational', $3, '#10b981', 1, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_status_id)
    .bind(project_id)
    .bind(format!("ms-{}", monitor_status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Checkout API', $3, 'API', $4, NOW(), NOW(), 1)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("mon-{}", monitor_id.simple()))
    .bind(monitor_status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig" (
               "_id", "projectId", "name", "slug", "hostname", "port", "fromEmail", "fromName",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Custom SMTP', $3, 'smtp.example.test', 587, 'status@example.test', 'Status', NOW(), NOW(), 1)"#,
    )
    .bind(smtp_id)
    .bind(project_id)
    .bind(format!("smtp-{}", smtp_id.simple()))
    .execute(&pool)
    .await?;

    // Status Page 1: has custom SMTP + custom Handlebars template.
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "pageTitle", "slug", "isPublicStatusPage",
               "showIncidentsOnStatusPage", "enableEmailSubscribers", "smtpConfigId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'A - Custom Page', 'Acme Custom Status', $3, TRUE, TRUE, TRUE, $4, NOW(), NOW(), 1)"#,
    )
    .bind(sp_custom_id)
    .bind(project_id)
    .bind(format!("sp-c-{}", sp_custom_id.simple()))
    .bind(smtp_id)
    .execute(&pool)
    .await?;
    // Status Page 2: uses real default SubscriberIncidentCreated.hbs / SubscriberIncidentNoteCreated.hbs.
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "projectId", "name", "pageTitle", "slug", "isPublicStatusPage",
               "showIncidentsOnStatusPage", "enableEmailSubscribers",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'B - Default Page', 'Acme Default Status', $3, TRUE, TRUE, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(sp_default_id)
    .bind(project_id)
    .bind(format!("sp-d-{}", sp_default_id.simple()))
    .execute(&pool)
    .await?;

    for sp_id in [sp_custom_id, sp_default_id] {
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" (
                   "_id", "projectId", "statusPageId", "monitorId", "displayName", "order",
                   "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, $4, 'Checkout API', 1, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sp_id)
        .bind(monitor_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageSubscriber" (
                   "_id", "projectId", "statusPageId", "subscriberEmail",
                   "isUnsubscribed", "isSubscriptionConfirmed", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, $3, 'sub@example.test', FALSE, TRUE, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(sp_id)
        .execute(&pool)
        .await?;
    }

    // Seed custom Handlebars template exercising severity, resources, URLs, #if, and both customFields paths.
    let tpl_id = Uuid::new_v4();
    let custom_body =
        "<section><h1>{{incidentTitle}}</h1><span class=\"sev\">{{incidentSeverity}}</span>\
        <div class=\"res\">{{affectedResources}}</div>\
        {{#if incidentLabels}}<p class=\"lbl\">Labels: {{incidentLabels}}</p>{{/if}}\
        <p class=\"cf1\">{{customFields.region}}</p>\
        <p class=\"cf2\">{{incident.customFields.region}}</p>\
        <a href=\"{{detailsUrl}}\">Details</a><a href=\"{{unsubscribeUrl}}\">Unsub</a>\
        <div class=\"desc\">{{incidentDescription}}</div></section>";
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriberNotificationTemplate" (
               "_id", "projectId", "templateName", "eventType", "notificationMethod",
               "emailSubject", "templateBody", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, 'Full HBS Created', 'Subscriber Incident Created', 'Email',
                     '[{{incidentSeverity}}] {{incidentTitle}} ({{customFields.region}})',
                     $3, NOW(), NOW(), 1)"#,
    )
    .bind(tpl_id)
    .bind(project_id)
    .bind(custom_body)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriberNotificationTemplateStatusPage" (
               "_id", "projectId", "statusPageId", "statusPageSubscriberNotificationTemplateId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_custom_id)
    .bind(tpl_id)
    .execute(&pool)
    .await?;

    let svc = pg_service(&pool);
    let recording = Arc::new(RecordingMailTransport::default());
    let mail_service = make_mail_service(
        Arc::new(PgEmailStore::new(Arc::clone(&svc))),
        Arc::clone(&recording),
    );

    let app = router(
        NotificationRouterState {
            twilio_public_base_url: PUBLIC_BASE.to_owned(),
            mail_service: Some(Arc::clone(&mail_service)),
            mail_transport: Some(Arc::clone(&recording) as _),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _)
        .with_pg_stores(pool.clone(), Arc::clone(&svc), None),
    );
    let owner_hdrs = auth.owner_headers();
    let owner_refs: Vec<(&str, &str)> = owner_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

    // 1. Preview IncidentCreated draft across custom + default status pages.
    let draft_payload = json!({
        "event": "IncidentCreated",
        "incident": {
            "title": "EU <script>alert(1)</script> Outage",
            "description": "Investigating **checkout** errors.",
            "incidentSeverityId": sev_id,
            "labelIds": [label_id],
            "monitorIds": [monitor_id],
            "statusPageIds": [sp_custom_id, sp_default_id],
            "customFields": { "Region": "us-east-1" },
            "isPrivate": false,
            "shouldStatusPageSubscribersBeNotifiedOnIncidentCreated": true
        }
    });
    let prev = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/preview",
        &owner_refs,
        &draft_payload,
    )
    .await?;
    assert_eq!(prev.status, StatusCode::OK, "{}", prev.text());
    let prev_json = prev.json()?;
    let pages = prev_json["statusPages"]
        .as_array()
        .ok_or("missing statusPages")?;
    assert_eq!(pages.len(), 2);

    // Custom Handlebars page checks
    let custom_page = pages
        .iter()
        .find(|p| p["statusPageId"] == sp_custom_id.to_string())
        .ok_or("missing custom status page")?;
    assert_eq!(
        custom_page["subject"],
        "[Critical] EU <script>alert(1)</script> Outage (us-east-1)"
    );
    let custom_html = custom_page["html"].as_str().ok_or("missing custom html")?;
    assert!(custom_html.contains("<span class=\"sev\">Critical</span>"));
    assert!(custom_html.contains("<div class=\"res\">Checkout API</div>"));
    assert!(custom_html.contains("<p class=\"lbl\">Labels: Payments</p>"));
    assert!(custom_html.contains("<p class=\"cf1\">us-east-1</p>"));
    assert!(custom_html.contains("<p class=\"cf2\">us-east-1</p>"));
    assert!(custom_html.contains("unsubscribe"));
    assert!(custom_html.contains("<strong>checkout</strong>"));
    assert!(
        !custom_html.contains("<script>alert(1)</script>"),
        "plain variable incidentTitle must be HTML-escaped in custom email body: {custom_html}"
    );

    // Default template page checks (real SubscriberIncidentCreated.hbs, NOT bare <h2> stub!)
    let default_page = pages
        .iter()
        .find(|p| p["statusPageId"] == sp_default_id.to_string())
        .ok_or("missing default status page")?;
    let default_html = default_page["html"]
        .as_str()
        .ok_or("missing default html")?;
    assert!(
        default_html.contains("<!DOCTYPE html>") || default_html.contains("<html"),
        "default preview must render full SubscriberIncidentCreated.hbs email template, got: {default_html}"
    );
    assert!(default_html.contains("Critical"));
    assert!(default_html.contains("Checkout API"));
    assert!(default_html.contains("us-east-1"));
    assert!(default_html.contains("unsubscribe"));

    // 2. Send-test for default status page delivers the real rendered SubscriberIncidentCreated.hbs email!
    let send_test_res = post_json_with_headers(
        &app,
        "/subscriber-notification-preview/send-test",
        &owner_refs,
        &json!({
            "event": "IncidentCreated",
            "statusPageId": sp_default_id,
            "incident": draft_payload["incident"]
        }),
    )
    .await?;
    assert_eq!(
        send_test_res.status,
        StatusCode::OK,
        "{}",
        send_test_res.text()
    );
    let sent = recording.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "owner-a5-prev@example.test");
    assert!(
        sent[0].html.contains("<!DOCTYPE html>") || sent[0].html.contains("<html"),
        "send-test must deliver real rendered template, got: {}",
        sent[0].html
    );
    assert!(sent[0].html.contains("Checkout API"));
    Ok(())
}

#[tokio::test]
async fn a5_t5_03_email_store_white_label_license_gate_and_cache_invalidation_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let svc = pg_service(&pool);

    // Seed GlobalConfig with white-label branding AND a data-URI PNG logo.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" (
               "_id", "brandingProductName", "brandingWebsiteUrl", "brandingLogo",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'Acme Enterprise Status', 'https://acme.example', 'data:image/png;base64,iVBORw0KGgo=', NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE SET
               "brandingProductName" = EXCLUDED."brandingProductName",
               "brandingWebsiteUrl" = EXCLUDED."brandingWebsiteUrl",
               "brandingLogo" = EXCLUDED."brandingLogo""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;

    // 1. Default Community Edition PgEmailStore::new MUST suppress white-label branding and logo.
    let community_store = PgEmailStore::new(Arc::clone(&svc));
    assert!(!community_store.is_white_label_active());
    assert!(community_store.saved_email_branding().await?.is_none());
    assert!(community_store.product_logo_bytes().await?.is_none());

    // 2. Dynamic white-label gate flips from active -> expired: branding + logo MUST gate
    //    AND MailService MUST immediately invalidate its cached branding without waiting for TTL!
    let wl_active = Arc::new(AtomicBool::new(true));
    let wl_flag = Arc::clone(&wl_active);
    let gated_store = Arc::new(
        PgEmailStore::new(Arc::clone(&svc))
            .with_white_label_gate(Arc::new(move || wl_flag.load(Ordering::SeqCst))),
    );
    assert!(gated_store.is_white_label_active());
    let (branding, _) = gated_store
        .saved_email_branding()
        .await?
        .ok_or("expected white-label branding while licensed")?;
    assert_eq!(
        branding.product_name.as_deref(),
        Some("Acme Enterprise Status")
    );
    assert_eq!(
        branding.website_url.as_deref(),
        Some("https://acme.example")
    );
    assert!(branding.email_logo_url.is_some());
    let logo = gated_store
        .product_logo_bytes()
        .await?
        .ok_or("expected white-label logo bytes while licensed")?;
    assert!(!logo.is_empty());

    let mail_service = make_mail_service(
        Arc::clone(&gated_store) as Arc<dyn EmailStore>,
        Arc::new(RecordingMailTransport::default()),
    );
    let mut vars = Map::new();
    vars.insert("subject".to_owned(), json!("Hello"));
    vars.insert("name".to_owned(), json!("Ops"));
    let env = EmailEnvelope {
        subject: "Welcome".to_owned(),
        is_subject_literal: true,
        template_type: Some("SignupWelcomeEmail.hbs".to_owned()),
        vars,
        body: None,
        language: None,
    };

    let rendered_licensed = mail_service.render(&env).await?;
    assert!(
        rendered_licensed.body.contains("Acme Enterprise Status"),
        "expected white-label product name when licensed: {}",
        rendered_licensed.body
    );

    // Expire White-Label license immediately (before 30s cache TTL elapses).
    wl_active.store(false, Ordering::SeqCst);
    assert!(!gated_store.is_white_label_active());
    assert!(gated_store.saved_email_branding().await?.is_none());
    assert!(gated_store.product_logo_bytes().await?.is_none());

    let rendered_unlicensed = mail_service.render(&env).await?;
    assert!(
        !rendered_unlicensed.body.contains("Acme Enterprise Status"),
        "expired White-Label license MUST immediately stop rendering custom branding: {}",
        rendered_unlicensed.body
    );
    Ok(())
}
