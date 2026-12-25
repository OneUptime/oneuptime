//! Wave F2 live-Postgres + mock-HTTP integration tests covering uncovered router handler branches
//! across `router/user_routes.rs`, `router/messaging_handlers.rs`, `router/sms_call_handlers.rs`,
//! `router/incoming_call/handlers.rs`, `router/callback_gateway_handlers.rs`, and
//! `router/alt_callbacks/handlers.rs`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::routing::{any, post};
use axum::{Json, Router};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_delivery_ledger::DeliveryConfig;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::router::alt_callbacks::{
    apply_smpp_delivery_receipt, AltProviderCallbackSecrets,
};
use ou_notifications::router::{NotificationRouterState, PgNotificationDataStore};
use ou_notifications::smpp_session::SmppDeliveryReceipt;
use ou_notifications::voice_sms::{
    compute_twilio_signature, AlternativeTelephonyDispatcher, TwilioClient, TwimlStep,
};
use serde_json::json;
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

use crate::router_support::{
    post_json, post_json_with_headers, router, send, FakeProvider, TestAuthFixture, TestResult,
};

const PUBLIC_BASE: &str = "https://oneuptime.test";
const TWILIO_SID: &str = concat!("AC", "f2000000000000000000000000000001");

fn pg_service(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "wave-f2-encryption-secret".to_owned(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn seed_project_and_user(pool: &PgPool, pid: Uuid, uid: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Wave F2', $2, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(pid)
    .bind(format!("f2p-{}", pid.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'F2 User', $2, $3, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(uid)
    .bind(format!("f2u-{}@example.test", uid.simple()))
    .bind(format!("f2u-{}", uid.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn user_routes_validation_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service(&pool);
    let auth_fix = TestAuthFixture::build()?;
    let project_id = Uuid::try_parse(&auth_fix.project_id)?;
    let other_project_id = Uuid::try_parse(&auth_fix.other_project_id)?;
    let admin_user_id = Uuid::try_parse(&auth_fix.master_admin_user_id)?;
    seed_project_and_user(&pool, project_id, admin_user_id).await?;
    seed_project_and_user(&pool, other_project_id, Uuid::new_v4()).await?;

    let owner_hdrs = auth_fix.owner_headers();
    let owner_refs: Vec<(&str, &str)> = owner_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let ma_hdrs = auth_fix.master_admin_headers();
    let ma_refs: Vec<(&str, &str)> = ma_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();

    // Seed: a ProjectSMTPConfig in other_project_id and an incomplete one in project_id
    let other_smtp_id = Uuid::new_v4();
    let incomplete_smtp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig"
           ("_id", "projectId", "name", "slug", "fromEmail", "fromName", "hostname", "port", "secure",
            "transportType", "authType", "amazonSesAuthenticationType", "failingNoticeSentToOwners",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'OtherSMTP', $3, 'other@test.example', 'Other', 'smtp.other.test', 587, TRUE,
                   'SMTP', 'Username and Password', 'Access Keys', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(other_smtp_id)
    .bind(other_project_id)
    .bind(format!("osmtp-{}", other_smtp_id.simple()))
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ProjectSMTPConfig"
           ("_id", "projectId", "name", "slug", "fromEmail", "fromName", "hostname", "port", "secure",
            "transportType", "authType", "amazonSesAuthenticationType", "failingNoticeSentToOwners",
            "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'IncompleteSMTP', $3, 'inc@test.example', 'Inc', '', 0, FALSE,
                   'SMTP', 'Username and Password', 'Access Keys', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(incomplete_smtp_id)
    .bind(project_id)
    .bind(format!("ismtp-{}", incomplete_smtp_id.simple()))
    .execute(&pool)
    .await?;

    let state = NotificationRouterState::default()
        .with_auth_resolver(Arc::clone(&auth_fix.resolver) as Arc<dyn ou_base_api::AuthResolver>)
        .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app = router(state);

    // 1. /smtp-config/test: nonexistent ID, other project's ID, incomplete SMTP config
    for smtp_id in [Uuid::new_v4(), other_smtp_id, incomplete_smtp_id] {
        let r = post_json_with_headers(
            &app,
            "/smtp-config/test",
            &owner_refs,
            &json!({"smtpConfigId": smtp_id, "toEmail": "a@example.test"}),
        )
        .await?;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }

    // 2. /server-test/sms invalid phone & /server-test/push not configured
    let r = post_json_with_headers(
        &app,
        "/server-test/sms",
        &ma_refs,
        &json!({"toPhone": "not-a-phone"}),
    )
    .await?;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    let r = post_json_with_headers(&app, "/server-test/push", &ma_refs, &json!({})).await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("not-set-up"), "push body={}", r.text());
    Ok(())
}

#[tokio::test]
async fn messaging_sms_call_incoming_gateway_and_alt_callbacks_edge_paths_pg() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = pg_service(&pool);
    let project_id = Uuid::new_v4();
    let user_id = Uuid::new_v4();
    seed_project_and_user(&pool, project_id, user_id).await?;

    // Mock Twilio & Gateway server
    let mock_srv = Router::new()
        .route(
            "/2010-04-01/Accounts/{sid}/Messages.json",
            post(|| async {
                (
                    StatusCode::CREATED,
                    Json(json!({"sid": "SM_SENS_1", "status": "queued"})),
                )
            }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/Calls.json",
            post(|| async {
                (
                    StatusCode::CREATED,
                    Json(json!({"sid": "CA_SENS_1", "status": "queued"})),
                )
            }),
        )
        .route("/health", any(|| async { Json(json!({"ok": true})) }))
        .route(
            "/send",
            post(|| async { Json(json!({"ok": true, "id": "gw-1"})) }),
        );
    let l = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", l.local_addr()?);
    let srv = tokio::spawn(async move {
        let _ = axum::serve(l, mock_srv).await;
    });

    // GlobalConfig with gateway URL + encrypted secret so /call-and-sms-gateway/test loads from DB!
    let gw_url = format!("{base}/send");
    let enc_gw_sec = ou_crypto::encrypt("gw-db-secret", "wave-f2-encryption-secret");
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "callAndSmsProvider", "callAndSmsGatewayUrl", "callAndSmsGatewaySecret", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Gateway', $2, $3, NOW(), NOW(), 1)
           ON CONFLICT ("_id") DO UPDATE
           SET "callAndSmsProvider" = EXCLUDED."callAndSmsProvider",
               "callAndSmsGatewayUrl" = EXCLUDED."callAndSmsGatewayUrl",
               "callAndSmsGatewaySecret" = EXCLUDED."callAndSmsGatewaySecret""#,
    )
    .bind(Uuid::nil())
    .bind(&gw_url)
    .bind(&enc_gw_sec)
    .execute(&pool)
    .await?;

    let auth_fix = TestAuthFixture::build()?;
    let ma_hdrs = auth_fix.master_admin_headers();
    let ma_refs: Vec<(&str, &str)> = ma_hdrs.iter().map(|(k, v)| (*k, v.as_str())).collect();
    // The gateway of the test runs on this machine.
    let this_machine = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };

    let state = NotificationRouterState {
        alternative_dispatcher: Arc::new(
            AlternativeTelephonyDispatcher::new().with_ssrf_policy(this_machine.clone()),
        ),
        twilio_client: Some(Arc::new(TwilioClient::new(
            TWILIO_SID,
            "tw-srv-tok",
            "+15550002222",
            Some(base.clone()),
        ))),
        twilio_webhook_auth_token: Some("tw-srv-tok".to_owned()),
        twilio_public_base_url: PUBLIC_BASE.to_owned(),
        alt_callback_secrets: AltProviderCallbackSecrets {
            vonage_signature_secrets: vec!["vonage-sec".to_owned()],
            ..AltProviderCallbackSecrets::default()
        },
        webhook_ssrf_policy: this_machine,
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth_fix.resolver) as Arc<dyn ou_base_api::AuthResolver>)
    .with_pg_stores(pool.clone(), Arc::clone(&service), None);
    let app = router(state);

    // 1. /telegram/send missing body -> 400
    let r = post_json(&app, "/telegram/send", &json!({"to": "123456"})).await?;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);
    assert!(r.text().contains("`body` is required"));

    // 2. /call-and-sms-gateway/test loads gateway from GlobalConfig
    let r = post_json(
        &app,
        "/call-and-sms-gateway/test",
        &json!({"event": "test", "id": "gw-req-1", "to": "+15551234567", "message": "Test gateway"}),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK, "gw test body={}", r.text());
    // What follows goes out through Twilio again.
    sqlx::query(r#"UPDATE "GlobalConfig" SET "callAndSmsProvider" = 'Twilio'"#)
        .execute(&pool)
        .await?;

    // 3. /telegram/register-webhook invalid URL & non-HTTPS URL
    for bad_url in ["not a url", "http://insecure.example.com/hook"] {
        let r = post_json_with_headers(
            &app,
            "/telegram/register-webhook",
            &ma_refs,
            &json!({"botToken": "123:ABC", "webhookUrl": bad_url}),
        )
        .await?;
        assert_eq!(r.status, StatusCode::BAD_REQUEST);
    }

    // 4. /webhook/send to unresolvable DNS host -> 400
    let r = post_json(
        &app,
        "/webhook/send",
        &json!({"url": "https://nonexistent.invalid.oneuptime.test/hook", "data": {"ok": true}}),
    )
    .await?;
    assert_eq!(r.status, StatusCode::BAD_REQUEST);

    // 5. Sensitive SMS & Call logging + alternate gather-input fields + default gather path on /call/twiml
    let r = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15551234567",
            "message": "Your secret OTP is 999999",
            "projectId": project_id,
            "isSensitive": true
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK, "sms body={}", r.text());

    let r = post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15551234567",
            "projectId": project_id,
            "isSensitive": true,
            "data": [
                {"sayMessage": "Your code is 1 2 3"},
                {"type": "gather-input", "message": "Press 1", "actionUrl": "/call/gather-input", "num_digits": 1, "timeout_seconds": 5}
            ]
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK, "call body={}", r.text());

    let r = post_json(
        &app,
        "/call/twiml",
        &json!({
            "steps": [TwimlStep::Say { message: "Press 1".to_owned() }]
        }),
    )
    .await?;
    assert_eq!(r.status, StatusCode::OK);
    assert!(r.text().contains("<Say"));

    // 6. Incoming call voice & dial-status error/delegation paths:
    //    - /incoming-call/webhook delegates to handle_incoming_call_voice
    //    - Missing store returns 400 Configuration error
    //    - A number of no policy returns 404, whoever signed the request
    //    - A policy without a configuration returns 400, whatever secrets the server has
    let app_no_store = router(NotificationRouterState::default());
    for path in ["/incoming-call/voice", "/incoming-call/dial-status"] {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/x-www-form-urlencoded")
            .body(Body::from(
                "To=%2B15550003333&From=%2B15559998888&CallSid=CA1",
            ))?;
        let reply = send(&app_no_store, req).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "path={path}");
    }

    // /incoming-call/webhook with incoming_call_store delegates directly to handle_incoming_call_voice!
    let req_wh = Request::builder()
        .method("POST")
        .uri("/incoming-call/webhook")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(
            "To=%2B15550003333&From=%2B15559998888&CallSid=CA1",
        ))?;
    let r_wh = send(&app, req_wh).await?;
    assert_eq!(r_wh.status, StatusCode::NOT_FOUND);

    // A policy without a call and SMS configuration
    let pol_id = Uuid::new_v4();
    let log_id = Uuid::new_v4();
    let item_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingCallPolicy"
           ("_id", "projectId", "name", "slug", "routingPhoneNumber", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'IncF2', $3, '+15550004444', NOW(), NOW(), 1)"#,
    )
    .bind(pol_id)
    .bind(project_id)
    .bind(format!("icpf2-{}", pol_id.simple()))
    .execute(&pool)
    .await?;

    let req_unconfigured = Request::builder()
        .method("POST")
        .uri("/incoming-call/voice")
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from(
            "To=%2B15550004444&From=%2B15559998888&CallSid=CA2",
        ))?;
    let r_unconfigured = send(&app, req_unconfigured).await?;
    assert_eq!(r_unconfigured.status, StatusCode::BAD_REQUEST);
    assert_eq!(r_unconfigured.text(), "Policy not configured correctly");

    // Signed with server Twilio token for unknown routing number -> 404
    let voice_params = BTreeMap::from([
        ("CallSid".to_owned(), vec!["CA3".to_owned()]),
        ("From".to_owned(), vec!["+15559998888".to_owned()]),
        ("To".to_owned(), vec!["+15550007777".to_owned()]),
    ]);
    let voice_sig = compute_twilio_signature(
        "tw-srv-tok",
        &format!("{PUBLIC_BASE}/incoming-call/voice"),
        &voice_params,
    );
    let req_signed = Request::builder()
        .method("POST")
        .uri("/incoming-call/voice")
        .header("content-type", "application/x-www-form-urlencoded")
        .header("x-twilio-signature", voice_sig)
        .body(Body::from(
            "To=%2B15550007777&From=%2B15559998888&CallSid=CA3",
        ))?;
    let r_signed = send(&app, req_signed).await?;
    assert_eq!(r_signed.status, StatusCode::NOT_FOUND);

    // Dial-status for nonexistent call log -> 404 Call log not found
    let req_ds_miss = Request::builder()
        .method("POST")
        .uri(format!("/incoming-call/dial-status/{log_id}/{item_id}"))
        .header("content-type", "application/x-www-form-urlencoded")
        .body(Body::from("DialCallStatus=failed"))?;
    let r_ds_miss = send(&app, req_ds_miss).await?;
    assert_eq!(r_ds_miss.status, StatusCode::NOT_FOUND);

    // 7. apply_smpp_delivery_receipt with real UserOnCallLogTimeline -> updates SmsLog & timeline!
    let exec_log_id = Uuid::new_v4();
    let exec_tl_id = Uuid::new_v4();
    let uocl_id = Uuid::new_v4();
    let tl_id = Uuid::new_v4();
    let tl_id_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLog"
           ("_id", "projectId", "status", "statusMessage", "userNotificationEventType",
            "onCallPolicyExecutionRepeatCount", "scheduleGapRetryCount", "isObserverPage",
            "testPageWalksEscalation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, 'Executing', 'Running', 'Incident Created', 0, 0, FALSE, FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(exec_log_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyExecutionLogTimeline"
           ("_id", "projectId", "onCallDutyPolicyExecutionLogId", "status", "statusMessage",
            "userNotificationEventType", "isNextInRotation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, 'NotificationSent', 'Sent', 'Incident Created', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(exec_tl_id)
    .bind(project_id)
    .bind(exec_log_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserOnCallLog"
           ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
            "status", "statusMessage", "userNotificationEventType", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, $5, 'Executing', 'Running', 'Incident Created', NOW(), NOW(), 1)"#,
    )
    .bind(uocl_id)
    .bind(project_id)
    .bind(user_id)
    .bind(exec_log_id)
    .bind(exec_tl_id)
    .execute(&pool)
    .await?;
    for tid in [tl_id, tl_id_2] {
        sqlx::query(
            r#"INSERT INTO "UserOnCallLogTimeline"
               ("_id", "projectId", "userId", "onCallDutyPolicyExecutionLogId", "onCallDutyPolicyExecutionLogTimelineId",
                "userNotificationLogId", "status", "statusMessage", "userNotificationEventType",
                "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, $6, 'Sending', 'Sending SMS', 'Incident Created', NOW(), NOW(), 1)"#,
        )
        .bind(tid)
        .bind(project_id)
        .bind(user_id)
        .bind(exec_log_id)
        .bind(exec_tl_id)
        .bind(uocl_id)
        .execute(&pool)
        .await?;
    }

    let sms_log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SmsLog"
           ("_id", "projectId", "toNumber", "fromNumber", "smsText", "status", "providerMessageId",
            "userOnCallLogTimelineId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, '+15551234567', '+15550001111', 'Alert', 'Sent', 'SMPP-F2-1', $3, NOW(), NOW(), 1)"#,
    )
    .bind(sms_log_id)
    .bind(project_id)
    .bind(tl_id)
    .execute(&pool)
    .await?;

    let store = PgNotificationDataStore::new(pool.clone(), Arc::clone(&service));
    let receipt_ok = apply_smpp_delivery_receipt(
        &store,
        &SmppDeliveryReceipt {
            message_id: "SMPP-F2-1".to_owned(),
            stat: "DELIVRD".to_owned(),
            status: "Delivered",
            err: Some("000".to_owned()),
            is_final: true,
            raw_text: String::new(),
        },
        DeliveryConfig::Server,
    )
    .await?;
    assert!(receipt_ok);
    let tl1_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(tl_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tl1_status, "Sent");

    // Second SMPP receipt with Undelivered status exercises timeline_outcome_for_sms_status Error path!
    let sms_log_id_2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SmsLog"
           ("_id", "projectId", "toNumber", "fromNumber", "smsText", "status", "providerMessageId",
            "userOnCallLogTimelineId", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, '+15551234567', '+15550001111', 'Alert2', 'Sent', 'SMPP-F2-2', $3, NOW(), NOW(), 1)"#,
    )
    .bind(sms_log_id_2)
    .bind(project_id)
    .bind(tl_id_2)
    .execute(&pool)
    .await?;
    let receipt_fail = apply_smpp_delivery_receipt(
        &store,
        &SmppDeliveryReceipt {
            message_id: "SMPP-F2-2".to_owned(),
            stat: "UNDELIV".to_owned(),
            status: "Undelivered",
            err: Some("042".to_owned()),
            is_final: true,
            raw_text: String::new(),
        },
        DeliveryConfig::Server,
    )
    .await?;
    assert!(receipt_fail);
    let tl2_status: String =
        sqlx::query_scalar(r#"SELECT "status" FROM "UserOnCallLogTimeline" WHERE "_id" = $1"#)
            .bind(tl_id_2)
            .fetch_one(&pool)
            .await?;
    assert_eq!(tl2_status, "Error");

    let fake_provider = FakeProvider::start(StatusCode::OK, "{}").await?;
    drop(fake_provider);
    srv.abort();
    Ok(())
}
