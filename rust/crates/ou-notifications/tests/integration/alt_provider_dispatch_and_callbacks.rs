//! End-to-end integration tests for `#14109` (alternative telephony provider
//! dispatch + all 13 authenticated delivery-status & answer callbacks) and
//! `#13926` (encrypted `GlobalConfig` & `WorkspaceProjectAuthToken` credential
//! loading from live PostgreSQL).
use crate::router_support;
use crate::router_support::{keyed_router, post_json, send, FakeProvider, TestResult};
use crate::support::{Answer, FakeServer};
use crate::telephony_support::dispatcher_asking;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::Utc;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::testing::ToldWorkflows;
use ou_db_pg::{find_table, InteractionProps, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::messaging_push::{TelegramClient, WhatsAppClient};
use ou_notifications::router::{
    is_valid_aws_sns_subscribe_url, map_aws_sms_status, map_azure_sms_status,
    map_plivo_call_status, map_plivo_sms_status, map_sinch_dice_outcome, map_sinch_sms_status,
    map_sip_voice_gateway_outcome, map_telnyx_call_status, map_telnyx_sms_status,
    map_vonage_call_status, map_vonage_sms_status, parse_telephony_provider_kind,
    verify_telnyx_webhook_signature, verify_vonage_webhook_jwt, AltProviderCallbackSecrets,
    NewCallLog, NewSmsLog, NotificationDataStore, NotificationRouterState, PgNotificationDataStore,
    SinchVoiceAppSecret,
};
use ou_notifications::secret_messages::{keep_call_words, CALL_NOT_LOGGED};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::{
    sign_sinch_voice_request, sign_sip_voice_gateway_payload, TelephonyProviderKind,
};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

fn sign_plivo_v3(
    method: &str,
    url: &str,
    params: &BTreeMap<String, String>,
    nonce: &str,
    auth_token: &str,
) -> String {
    let mut base = url.to_owned();
    if !params.is_empty() {
        let mut sorted: Vec<(&String, &String)> = params.iter().collect();
        sorted.sort_by_key(|(a, _)| *a);
        let query_joined: String = sorted.iter().map(|(k, v)| format!("{k}{v}")).collect();
        base.push(if url.contains('?') { '.' } else { '?' });
        base.push_str(&query_joined);
    }
    let _ = method;
    let mut signing_input = base;
    signing_input.push('.');
    signing_input.push_str(nonce);
    let key = hmac::Key::new(hmac::HMAC_SHA256, auth_token.as_bytes());
    STANDARD.encode(hmac::sign(&key, signing_input.as_bytes()).as_ref())
}

fn sign_vonage_hs256(secret: &str, body: &[u8], exp: i64) -> String {
    let header_b64 = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let payload_hash = hex::encode(Sha256::digest(body));
    let claims = json!({
        "exp": exp,
        "payload_hash": payload_hash,
    });
    let payload_b64 = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
    let signing_input = format!("{header_b64}.{payload_b64}");
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let sig_b64 = URL_SAFE_NO_PAD.encode(hmac::sign(&key, signing_input.as_bytes()).as_ref());
    format!("Bearer {signing_input}.{sig_b64}")
}

async fn seed_project(pool: &PgPool) -> Result<Uuid, Box<dyn std::error::Error>> {
    let project_id = Uuid::new_v4();
    let slug = format!("alt-cb-{}", project_id.simple());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind("Alt Provider Project")
    .bind(&slug)
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn read_sms_status(
    pool: &PgPool,
    log_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::try_parse(log_id)?;
    let row = sqlx::query(r#"SELECT "status" FROM "SmsLog" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(row.get::<String, _>("status"))
}

async fn read_call_status(
    pool: &PgPool,
    log_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::try_parse(log_id)?;
    let row = sqlx::query(r#"SELECT "status" FROM "CallLog" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok(row.get::<String, _>("status"))
}

/// A Sinch voice callback `body`, signed by the application `(key, secret)` at `at`.
async fn sinch_voice(
    app: &axum::Router,
    body: &'static str,
    (key, secret): (&str, &str),
    at: &str,
) -> Result<router_support::Reply, Box<dyn std::error::Error>> {
    let (authorization, timestamp) = sign_sinch_voice_request(
        "POST",
        "/call/sinch-voice-callback",
        body,
        "application/json",
        key,
        secret,
        at,
    )?;
    send(
        app,
        Request::builder()
            .method("POST")
            .uri("/call/sinch-voice-callback")
            .header("content-type", "application/json")
            .header("x-timestamp", &timestamp)
            .header("authorization", &authorization)
            .body(Body::from(body))?,
    )
    .await
}

#[test]
fn alt_provider_status_mappers_and_validators_match_node_parity() {
    assert_eq!(
        parse_telephony_provider_kind("AwsEndUserMessaging"),
        Some(TelephonyProviderKind::AwsEndUserMessaging)
    );
    assert_eq!(
        parse_telephony_provider_kind("AmazonSns"),
        Some(TelephonyProviderKind::AmazonSns)
    );
    assert_eq!(
        parse_telephony_provider_kind("AzureCommunicationServices"),
        Some(TelephonyProviderKind::AzureAcs)
    );
    assert_eq!(
        parse_telephony_provider_kind("SipVoiceGateway"),
        Some(TelephonyProviderKind::SipVoiceGateway)
    );
    assert_eq!(
        parse_telephony_provider_kind("smpp"),
        Some(TelephonyProviderKind::Smpp)
    );
    assert_eq!(
        parse_telephony_provider_kind("snpp"),
        Some(TelephonyProviderKind::Snpp)
    );

    assert!(is_valid_aws_sns_subscribe_url(
        "https://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription"
    ));
    assert!(is_valid_aws_sns_subscribe_url(
        "https://sns.us-gov-west-1.amazonaws.com/?Action=ConfirmSubscription"
    ));
    assert!(!is_valid_aws_sns_subscribe_url(
        "http://sns.us-east-1.amazonaws.com/?Action=ConfirmSubscription"
    ));
    assert!(!is_valid_aws_sns_subscribe_url(
        "https://evil.example.com/?Action=ConfirmSubscription"
    ));

    assert_eq!(map_aws_sms_status("TEXT_DELIVERED"), Some("Delivered"));
    assert_eq!(map_aws_sms_status("TEXT_SPAM"), Some("Undelivered"));
    assert_eq!(map_aws_sms_status("FAILURE"), Some("Failed"));
    assert_eq!(map_aws_sms_status("TEXT_QUEUED"), Some("Sent"));

    assert_eq!(map_telnyx_sms_status("delivered"), Some("Delivered"));
    assert_eq!(
        map_telnyx_sms_status("delivery_failed"),
        Some("Undelivered")
    );
    assert_eq!(map_telnyx_call_status("completed", ""), Some("Success"));
    assert_eq!(
        map_telnyx_call_status("completed", "machine_end_beep"),
        Some("Voicemail")
    );
    assert_eq!(map_telnyx_call_status("busy", ""), Some("Busy"));

    assert_eq!(map_vonage_sms_status("delivered"), Some("Delivered"));
    assert_eq!(map_vonage_sms_status("undeliverable"), Some("Undelivered"));
    // Node #13497: Vonage "answered" is mid-call, NOT a terminal outcome.
    assert_eq!(map_vonage_call_status("answered"), None);
    assert_eq!(map_vonage_call_status("completed"), Some("Success"));
    assert_eq!(map_vonage_call_status("machine"), Some("Voicemail"));
    assert_eq!(map_vonage_call_status("unanswered"), Some("Missed Call"));

    assert_eq!(map_plivo_sms_status("delivered"), Some("Delivered"));
    assert_eq!(
        map_plivo_call_status("completed", "true"),
        Some("Voicemail")
    );
    assert_eq!(map_plivo_call_status("no-answer", ""), Some("Missed Call"));

    assert_eq!(map_azure_sms_status("delivered"), Some("Delivered"));
    assert_eq!(map_azure_sms_status("optedOut"), Some("Undelivered"));

    assert_eq!(map_sinch_sms_status("Delivered"), Some("Delivered"));
    assert_eq!(map_sinch_dice_outcome("ANSWERED", ""), Some("Success"));
    assert_eq!(map_sinch_dice_outcome("BUSY", ""), Some("Busy"));
    assert_eq!(map_sinch_dice_outcome("NOANSWER", ""), Some("Missed Call"));

    assert_eq!(map_sip_voice_gateway_outcome("answered"), Some("Success"));
    assert_eq!(
        map_sip_voice_gateway_outcome("no_answer"),
        Some("Missed Call")
    );
    assert_eq!(map_sip_voice_gateway_outcome("rejected"), Some("Error"));
}

/// A SIP Voice Gateway callback's status message is written as Node's
/// `processSipVoiceGatewayStatusCallback` wrote it: the gateway's words (else
/// that it reported the status), then the SIP code and the key, in brackets.
#[test]
fn a_sip_voice_gateway_status_message_reads_as_nodes() {
    use ou_notifications::router::alt_callbacks::sip_voice_gateway_status_message;
    let failed = json!({
        "status": "failed",
        "statusMessage": " unable to verify the first certificate ",
        "sipStatusCode": 0,
    });
    assert_eq!(
        sip_voice_gateway_status_message(Some(&failed), "failed", Some("0"), None),
        "unable to verify the first certificate (SIP 0)"
    );
    assert_eq!(
        sip_voice_gateway_status_message(
            Some(&json!({"status": "answered"})),
            "answered",
            Some("200"),
            Some("1")
        ),
        "SIP Voice Gateway reported call status: answered. (SIP 200, DTMF 1)"
    );
    assert_eq!(
        sip_voice_gateway_status_message(None, "no_answer", None, None),
        "SIP Voice Gateway reported call status: no_answer."
    );
}

#[test]
fn telnyx_ed25519_and_vonage_hs256_verifiers_enforce_crypto_and_freshness() -> TestResult {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)?;
    let kp = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref())?;
    let raw_pub_b64 = STANDARD.encode(kp.public_key().as_ref());

    let now = Utc::now().timestamp();
    let body = br#"{"data":{"payload":{"status":"delivered"}}}"#;
    let ts_str = now.to_string();
    let mut msg = format!("{ts_str}|").into_bytes();
    msg.extend_from_slice(body);
    let sig_b64 = STANDARD.encode(kp.sign(&msg).as_ref());

    assert!(verify_telnyx_webhook_signature(
        &raw_pub_b64,
        Some(&ts_str),
        Some(&sig_b64),
        body,
        now
    ));
    // Stale (> 300s) rejected.
    assert!(!verify_telnyx_webhook_signature(
        &raw_pub_b64,
        Some(&ts_str),
        Some(&sig_b64),
        body,
        now + 301
    ));
    // Tampered body rejected.
    assert!(!verify_telnyx_webhook_signature(
        &raw_pub_b64,
        Some(&ts_str),
        Some(&sig_b64),
        b"{}",
        now
    ));

    // Vonage HS256 JWT with payload_hash verification.
    let auth = sign_vonage_hs256("vonage-sec-1", body, now + 60);
    assert!(verify_vonage_webhook_jwt(
        Some(&auth),
        "vonage-sec-1",
        body,
        now
    ));
    // Tampered body fails payload_hash check.
    assert!(!verify_vonage_webhook_jwt(
        Some(&auth),
        "vonage-sec-1",
        b"tampered",
        now
    ));
    // Expired beyond 30s grace rejected.
    let expired = sign_vonage_hs256("vonage-sec-1", body, now - 60);
    assert!(!verify_vonage_webhook_jwt(
        Some(&expired),
        "vonage-sec-1",
        body,
        now
    ));
    Ok(())
}

#[tokio::test]
async fn live_pg_alternative_provider_dispatch_and_all_13_authenticated_callbacks() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "alt-cb-enc-key-0123456789abcdef".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = seed_project(&pool).await?;
    let project_id_str = project_id.to_string();

    // Generate Telnyx Ed25519 keypair for signed Telnyx callbacks.
    let rng = SystemRandom::new();
    let telnyx_pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)?;
    let telnyx_kp = Ed25519KeyPair::from_pkcs8(telnyx_pkcs8.as_ref())?;
    let telnyx_pub_b64 = STANDARD.encode(telnyx_kp.public_key().as_ref());

    // Telnyx takes the SMS, then Plivo the call.
    let providers = FakeServer::start(vec![
        Answer::json(200, &json!({ "data": { "id": "telnyx-msg-1" } })),
        Answer::json(201, &json!({ "request_uuid": "plivo-call-1" })),
    ])
    .await?;

    // Save a project Plivo config in ProjectCallSMSConfig (encrypted providerSecrets!).
    let cfg_table = find_table("ProjectCallSMSConfig").ok_or("ProjectCallSMSConfig missing")?;
    let mut plivo_row: PgRow = Map::new();
    plivo_row.insert("projectId".to_owned(), json!(project_id_str));
    plivo_row.insert("name".to_owned(), json!("Project Plivo"));
    plivo_row.insert("providerType".to_owned(), json!("Plivo"));
    plivo_row.insert(
        "providerConfig".to_owned(),
        json!({ "authId": "MAPLIVO123", "fromNumber": "+15550009999" }),
    );
    plivo_row.insert(
        "providerSecrets".to_owned(),
        json!(json!({ "authToken": "plivo-proj-secret" }).to_string()),
    );
    let created_plivo_cfg = service
        .create(cfg_table, plivo_row, &InteractionProps::root(), Vec::new())
        .await?;
    let plivo_cfg_id = created_plivo_cfg
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing plivo config id")?
        .to_owned();

    let sinch_app_secret = STANDARD.encode(b"sinch-secret-bytes-12345");
    let amazon = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    let state = Arc::new(
        NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.local".to_owned(),
            aws_sns_base_url_override: Some(amazon.base.clone()),
            alternative_dispatcher: Arc::new(dispatcher_asking(&providers.base)?),
            alt_callback_secrets: AltProviderCallbackSecrets {
                aws_webhook_verify_tokens: vec!["aws-tok-99".to_owned()],
                telnyx_public_keys: vec![telnyx_pub_b64],
                vonage_signature_secrets: vec!["vonage-sig-sec".to_owned()],
                plivo_auth_tokens: vec![], // loaded from ProjectCallSMSConfig!
                azure_webhook_secrets: vec!["azure-ev-sec".to_owned()],
                sinch_voice_apps: vec![SinchVoiceAppSecret {
                    application_key: "sinch-app-key".to_owned(),
                    application_secret: sinch_app_secret.clone(),
                    project_id: Some(project_id_str.clone()),
                }],
                sip_gateway_secrets: vec!["sip-gw-sec".to_owned()],
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );
    let app = keyed_router(Arc::clone(&state));
    let store = PgNotificationDataStore::new(pool.clone(), Arc::clone(&service));
    let told = ToldWorkflows::install(&pool);

    // 1. /sms/send via inline customProviderConfig (Telnyx) -> dispatches & writes SmsLog.
    let sms_resp = post_json(
        &app,
        "/sms/send",
        &json!({
            "to": "+15551112222",
            "message": "Telnyx outage alert",
            "projectId": project_id_str,
            "customProviderConfig": {
                "providerType": "Telnyx",
                "providerConfig": { "fromNumber": "+15550001111" },
                "providerSecrets": {
                    "apiKey": "KEY_TELNYX"
                }
            }
        }),
    )
    .await?;
    assert_eq!(sms_resp.status, StatusCode::OK);
    let telnyx_req = providers.request(0)?;
    assert_eq!(telnyx_req.path, "/v2/messages");
    assert_eq!(telnyx_req.header("host"), "api.telnyx.com");
    let telnyx_log = store
        .find_sms_log_by_provider_message_id("telnyx-msg-1")
        .await?
        .ok_or("telnyx SmsLog missing")?;
    // The workflows that wait for a new SMS log start once it says that this one went out (#17122).
    let started = told.rows_created("SmsLog");
    assert_eq!(started.len(), 1, "{started:?}");
    assert_eq!(started[0]["_id"], telnyx_log.id);
    assert_eq!(started[0]["status"], "Sent");
    let telnyx_cb_tok = telnyx_log
        .status_callback_token
        .clone()
        .ok_or("missing telnyx callback token")?;

    // 2. /call/make-call via projectCallSmsConfigId (Plivo loaded from PG!) -> dispatches & writes CallLog.
    let call_resp = post_json(
        &app,
        "/call/make-call",
        &json!({
            "to": "+15551113333",
            "projectId": project_id_str,
            "projectCallSmsConfigId": plivo_cfg_id,
            "steps": [{ "type": "say", "message": "Database primary is down." }]
        }),
    )
    .await?;
    assert_eq!(call_resp.status, StatusCode::OK);
    assert_eq!(providers.hits(), 2);
    let plivo_req = providers.request(1)?;
    assert_eq!(plivo_req.path, "/v1/Account/MAPLIVO123/Call/");
    assert_eq!(plivo_req.header("host"), "api.plivo.com");
    let plivo_call_log = store
        .find_call_log_by_provider_call_id("plivo-call-1")
        .await?
        .ok_or("plivo CallLog missing")?;
    assert_eq!(told.created("CallLog"), [plivo_call_log.id.as_str()]);
    let plivo_cb_tok = plivo_call_log
        .status_callback_token
        .clone()
        .ok_or("missing plivo callback token")?;

    // 3. Telnyx SMS callback: forged sig -> 403; valid Ed25519 sig -> 200 & Delivered.
    let now = Utc::now().timestamp();
    let ts_str = now.to_string();
    let telnyx_sms_body = r#"{"data":{"payload":{"to":[{"status":"delivered"}]}}}"#;
    let forged = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/sms/telnyx-status-callback/{}/{telnyx_cb_tok}",
                telnyx_log.id
            ))
            .header("telnyx-timestamp", &ts_str)
            .header("telnyx-signature-ed25519", STANDARD.encode([0u8; 64]))
            .body(Body::from(telnyx_sms_body))?,
    )
    .await?;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);

    let mut sign_msg = format!("{ts_str}|").into_bytes();
    sign_msg.extend_from_slice(telnyx_sms_body.as_bytes());
    let valid_sig = STANDARD.encode(telnyx_kp.sign(&sign_msg).as_ref());
    let ok = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/sms/telnyx-status-callback/{}/{telnyx_cb_tok}",
                telnyx_log.id
            ))
            .header("telnyx-timestamp", &ts_str)
            .header("telnyx-signature-ed25519", &valid_sig)
            .body(Body::from(telnyx_sms_body))?,
    )
    .await?;
    assert_eq!(ok.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &telnyx_log.id).await?, "Delivered");

    // 4. Plivo Call Answer XML + Plivo Call Status Callback (verified against project PG authToken!).
    let answer_path = format!("/call/plivo-answer/{}/{plivo_cb_tok}", plivo_call_log.id);
    let answer_url = format!("https://oneuptime.local{answer_path}");
    let answer_sig = sign_plivo_v3(
        "POST",
        &answer_url,
        &BTreeMap::new(),
        "n-ans",
        "plivo-proj-secret",
    );
    let answer_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(&answer_path)
            .header("x-plivo-signature-v3", &answer_sig)
            .header("x-plivo-signature-v3-nonce", "n-ans")
            .body(Body::empty())?,
    )
    .await?;
    assert_eq!(answer_resp.status, StatusCode::OK);
    let answer_xml = answer_resp.text();
    assert!(
        answer_xml.contains("<Speak") && answer_xml.contains(">Database primary is down.</Speak>"),
        "unexpected Plivo answer XML: {answer_xml}"
    );

    let status_path = format!(
        "/call/plivo-status-callback/{}/{plivo_cb_tok}",
        plivo_call_log.id
    );
    let status_url = format!("https://oneuptime.local{status_path}");
    let status_params = BTreeMap::from([
        ("CallStatus".to_owned(), "completed".to_owned()),
        ("Machine".to_owned(), "true".to_owned()),
    ]);
    let status_sig = sign_plivo_v3(
        "POST",
        &status_url,
        &status_params,
        "n-st",
        "plivo-proj-secret",
    );
    let plivo_st_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(&status_path)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-plivo-signature-v3", &status_sig)
            .header("x-plivo-signature-v3-nonce", "n-st")
            .body(Body::from("CallStatus=completed&Machine=true"))?,
    )
    .await?;
    assert_eq!(plivo_st_resp.status, StatusCode::OK);
    assert_eq!(
        read_call_status(&pool, &plivo_call_log.id).await?,
        "Voicemail"
    );

    // 5. AWS End User Messaging SNS: SubscriptionConfirmation host validation + Notification delivery report.
    let aws_sms_id = store
        .create_sms_log(&NewSmsLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550004444".to_owned(),
            sms_text: "AWS SMS".to_owned(),
            status: "Sent".to_owned(),
            provider_type: Some("AwsEndUserMessaging".to_owned()),
            provider_message_id: Some("aws-mid-7".to_owned()),
            status_callback_token: Some("tok-aws".to_owned()),
            ..NewSmsLog::default()
        })
        .await?;
    // Wrong token -> 403
    assert_eq!(
        post_json(&app, "/sms/aws-status-callback/wrong", &json!({}))
            .await?
            .status,
        StatusCode::FORBIDDEN
    );
    // Forged SubscribeURL host -> 403
    assert_eq!(
        post_json(
            &app,
            "/sms/aws-status-callback/aws-tok-99",
            &json!({ "Type": "SubscriptionConfirmation", "SubscribeURL": "https://evil.test/confirm" })
        )
        .await?
        .status,
        StatusCode::FORBIDDEN
    );
    // Valid SNS SubscriptionConfirmation -> 200
    let sub_ok = post_json(
        &app,
        "/sms/aws-status-callback/aws-tok-99",
        &json!({ "Type": "SubscriptionConfirmation", "SubscribeURL": "https://sns.us-east-1.amazonaws.com/?Action=Confirm" }),
    )
    .await?;
    assert_eq!(sub_ok.status, StatusCode::OK);
    assert_eq!(amazon.hits(), 1);
    // Valid SNS Notification -> updates SmsLog to Delivered
    let notif_ok = post_json(
        &app,
        "/sms/aws-status-callback/aws-tok-99",
        &json!({
            "Type": "Notification",
            "Message": json!({ "eventType": "TEXT_DELIVERED", "originationMessageId": "aws-mid-7" }).to_string()
        }),
    )
    .await?;
    assert_eq!(notif_ok.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &aws_sms_id).await?, "Delivered");

    // 6. Azure ACS Event Grid SMS validation handshake + SMSDeliveryReportReceived + CallAutomation event.
    let az_sms_id = store
        .create_sms_log(&NewSmsLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550005555".to_owned(),
            sms_text: "Azure SMS".to_owned(),
            status: "Sent".to_owned(),
            provider_type: Some("AzureCommunicationServices".to_owned()),
            provider_message_id: Some("az-mid-9".to_owned()),
            ..NewSmsLog::default()
        })
        .await?;
    let handshake = post_json(
        &app,
        "/sms/azure-acs-events/azure-ev-sec",
        &json!([{
            "eventType": "Microsoft.EventGrid.SubscriptionValidationEvent",
            "data": { "validationCode": "VAL-999" }
        }]),
    )
    .await?;
    assert_eq!(handshake.status, StatusCode::OK);
    assert_eq!(
        handshake.json()?,
        json!({ "validationResponse": "VAL-999" })
    );

    let az_rep = post_json(
        &app,
        "/sms/azure-acs-events/azure-ev-sec",
        &json!([{
            "eventType": "Microsoft.Communication.SMSDeliveryReportReceived",
            "data": { "messageId": "az-mid-9", "deliveryStatus": "OptedOut" }
        }]),
    )
    .await?;
    assert_eq!(az_rep.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &az_sms_id).await?, "Undelivered");

    let az_call_id = store
        .create_call_log(&NewCallLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550005555".to_owned(),
            call_data: json!({ "message": "Azure call" }),
            status: "Calling".to_owned(),
            status_callback_token: Some("az-call-tok".to_owned()),
            ..NewCallLog::default()
        })
        .await?;
    // That a call was hung up does not say that anybody answered it.
    for (event, status) in [
        (
            json!([{ "type": "Microsoft.Communication.CallDisconnected" }]),
            "Calling",
        ),
        (
            json!([{
                "type": "Microsoft.Communication.CreateCallFailed",
                "data": { "resultInformation": { "code": 480, "message": "No answer" } }
            }]),
            "Missed Call",
        ),
    ] {
        let events_url = format!("/call/azure-acs-events/{az_call_id}/az-call-tok");
        let taken = post_json(&app, &events_url, &event).await?;
        assert_eq!(taken.status, StatusCode::OK);
        assert_eq!(read_call_status(&pool, &az_call_id).await?, status);
    }

    // 7. Vonage SMS & Call callbacks with HS256 JWT + payload_hash.
    let von_sms_id = store
        .create_sms_log(&NewSmsLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550006666".to_owned(),
            sms_text: "Vonage SMS".to_owned(),
            status: "Sent".to_owned(),
            status_callback_token: Some("von-sms-tok".to_owned()),
            ..NewSmsLog::default()
        })
        .await?;
    let von_sms_body = br#"{"status":"delivered"}"#;
    let von_sms_jwt = sign_vonage_hs256("vonage-sig-sec", von_sms_body, now + 60);
    let von_sms_ok = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/sms/vonage-status-callback/{von_sms_id}/von-sms-tok"
            ))
            .header("content-type", "application/json")
            .header("authorization", &von_sms_jwt)
            .body(Body::from(&von_sms_body[..]))?,
    )
    .await?;
    assert_eq!(von_sms_ok.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &von_sms_id).await?, "Delivered");

    let von_call_id = store
        .create_call_log(&NewCallLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550006666".to_owned(),
            call_data: json!({ "message": "Vonage call" }),
            status: "Calling".to_owned(),
            status_callback_token: Some("von-call-tok".to_owned()),
            ..NewCallLog::default()
        })
        .await?;
    let von_call_body = br#"{"status":"completed"}"#;
    let von_call_jwt = sign_vonage_hs256("vonage-sig-sec", von_call_body, now + 60);
    let von_call_ok = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/call/vonage-status-callback/{von_call_id}/von-call-tok"
            ))
            .header("content-type", "application/json")
            .header("authorization", &von_call_jwt)
            .body(Body::from(&von_call_body[..]))?,
    )
    .await?;
    assert_eq!(von_call_ok.status, StatusCode::OK);
    assert_eq!(read_call_status(&pool, &von_call_id).await?, "Success");

    // 8. Sinch SMS & Sinch Voice (ACE SVAML + DICE status update with Application HMAC).
    let sinch_sms_id = store
        .create_sms_log(&NewSmsLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550007777".to_owned(),
            sms_text: "Sinch SMS".to_owned(),
            status: "Sent".to_owned(),
            status_callback_token: Some("sinch-sms-tok".to_owned()),
            ..NewSmsLog::default()
        })
        .await?;
    assert_eq!(
        post_json(
            &app,
            &format!("/sms/sinch-status-callback/{sinch_sms_id}/sinch-sms-tok"),
            &json!({ "status": "Delivered" })
        )
        .await?
        .status,
        StatusCode::OK
    );
    assert_eq!(read_sms_status(&pool, &sinch_sms_id).await?, "Delivered");

    let sinch_call_id = store
        .create_call_log(&NewCallLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550007777".to_owned(),
            call_data: json!({ "message": "Sinch critical alert" }),
            status: "Calling".to_owned(),
            provider_call_id: Some("sinch-cid-42".to_owned()),
            ..NewCallLog::default()
        })
        .await?;
    let sinch_ace_body = r#"{"event":"ace","callid":"sinch-cid-42"}"#;
    let (ace_auth, ace_ts) = sign_sinch_voice_request(
        "POST",
        "/call/sinch-voice-callback",
        sinch_ace_body,
        "application/json",
        "sinch-app-key",
        &sinch_app_secret,
        "2026-12-15T00:00:00.000Z",
    )?;
    let ace_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/call/sinch-voice-callback")
            .header("content-type", "application/json")
            .header("x-timestamp", &ace_ts)
            .header("authorization", &ace_auth)
            .body(Body::from(sinch_ace_body))?,
    )
    .await?;
    assert_eq!(ace_resp.status, StatusCode::OK);
    assert_eq!(
        ace_resp.json()?["instructions"][0]["text"],
        "Sinch critical alert"
    );

    let sinch_dice_body = r#"{"event":"dice","callid":"sinch-cid-42","result":"BUSY"}"#;
    let (dice_auth, dice_ts) = sign_sinch_voice_request(
        "POST",
        "/call/sinch-voice-callback",
        sinch_dice_body,
        "application/json",
        "sinch-app-key",
        &sinch_app_secret,
        "2026-12-15T00:00:05.000Z",
    )?;
    let dice_resp = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/call/sinch-voice-callback")
            .header("content-type", "application/json")
            .header("x-timestamp", &dice_ts)
            .header("authorization", &dice_auth)
            .body(Body::from(sinch_dice_body))?,
    )
    .await?;
    assert_eq!(dice_resp.status, StatusCode::OK);
    assert_eq!(read_call_status(&pool, &sinch_call_id).await?, "Busy");

    // 9. SIP Voice Gateway signed callback (X-OneUptime-Signature + per-log token).
    let sip_call_id = store
        .create_call_log(&NewCallLog {
            project_id: Some(project_id_str.clone()),
            to_number: "+15550008888".to_owned(),
            call_data: json!({ "message": "SIP call" }),
            status: "Calling".to_owned(),
            status_callback_token: Some("sip-call-tok".to_owned()),
            ..NewCallLog::default()
        })
        .await?;
    let sip_body = r#"{"status":"no_answer"}"#;
    let sip_sig = sign_sip_voice_gateway_payload(sip_body, "sip-gw-sec");
    let sip_ok = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/call/sip-status-callback/{sip_call_id}/sip-call-tok"
            ))
            .header("content-type", "application/json")
            .header("x-oneuptime-signature", &sip_sig)
            .body(Body::from(sip_body))?,
    )
    .await?;
    assert_eq!(sip_ok.status, StatusCode::OK);
    assert_eq!(read_call_status(&pool, &sip_call_id).await?, "Missed Call");

    // Forged SIP signature rejected with 403.
    let sip_bad = send(
        &app,
        Request::builder()
            .method("POST")
            .uri(format!(
                "/call/sip-status-callback/{sip_call_id}/sip-call-tok"
            ))
            .header("content-type", "application/json")
            .header("x-oneuptime-signature", "sha256=deadbeef")
            .body(Body::from(sip_body))?,
    )
    .await?;
    assert_eq!(sip_bad.status, StatusCode::FORBIDDEN);

    Ok(())
}

/// A project's provider secret reports only on its own project's messages and calls (Node's
/// `resolveAuthorizedAwsAccount`, `resolveAuthorizedAzureAccount`, `resolveAuthorizedSinchApp`):
/// another project's token or application changes nothing of them and hears none of their text,
/// while the project's own and the installation's still do.
#[tokio::test]
async fn live_pg_a_projects_provider_secret_reports_only_on_its_own_projects_messages() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "alt-cb-enc-key-0123456789abcdef".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let (alpha, beta) = (seed_project(&pool).await?, seed_project(&pool).await?);
    let sinch_secret_alpha = STANDARD.encode(b"sinch-secret-of-alpha-123");
    let sinch_secret_beta = STANDARD.encode(b"sinch-secret-of-beta-4567");
    let cfg_table = find_table("ProjectCallSMSConfig").ok_or("ProjectCallSMSConfig missing")?;
    for (project, provider, config, secrets) in [
        (
            alpha,
            "AWS End User Messaging",
            json!({}),
            json!({ "webhookVerifyToken": "aws-tok-alpha" }),
        ),
        (
            beta,
            "AWS End User Messaging",
            json!({}),
            json!({ "webhookVerifyToken": "aws-tok-beta" }),
        ),
        (
            alpha,
            "Azure Communication Services",
            json!({}),
            json!({ "webhookSecret": "az-sec-alpha" }),
        ),
        (
            beta,
            "Azure Communication Services",
            json!({}),
            json!({ "webhookSecret": "az-sec-beta" }),
        ),
        (
            alpha,
            "Sinch",
            json!({ "applicationKey": "sinch-key-alpha" }),
            json!({ "applicationSecret": sinch_secret_alpha }),
        ),
        (
            beta,
            "Sinch",
            json!({ "applicationKey": "sinch-key-beta" }),
            json!({ "applicationSecret": sinch_secret_beta }),
        ),
    ] {
        let mut row: PgRow = Map::new();
        row.insert("projectId".to_owned(), json!(project.to_string()));
        row.insert("name".to_owned(), json!(format!("{provider} of {project}")));
        row.insert("providerType".to_owned(), json!(provider));
        row.insert("providerConfig".to_owned(), config);
        row.insert("providerSecrets".to_owned(), json!(secrets.to_string()));
        service
            .create(cfg_table, row, &InteractionProps::root(), Vec::new())
            .await?;
    }
    let state = Arc::new(
        NotificationRouterState {
            alt_callback_secrets: AltProviderCallbackSecrets {
                aws_webhook_verify_tokens: vec!["aws-tok-installation".to_owned()],
                azure_webhook_secrets: vec!["az-sec-installation".to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool.clone(), Arc::clone(&service), None),
    );
    let app = keyed_router(Arc::clone(&state));
    let store = PgNotificationDataStore::new(pool.clone(), Arc::clone(&service));
    let sms_of_beta = |provider: &str, message_id: &str| NewSmsLog {
        project_id: Some(beta.to_string()),
        to_number: "+15550101010".to_owned(),
        sms_text: "Beta's alert".to_owned(),
        status: "Sent".to_owned(),
        provider_type: Some(provider.to_owned()),
        provider_message_id: Some(message_id.to_owned()),
        ..NewSmsLog::default()
    };

    // AWS End User Messaging: alpha's token is refused for beta's message, which stays as it was.
    let aws = store
        .create_sms_log(&sms_of_beta("AWS End User Messaging", "aws-mid-beta"))
        .await?;
    let delivered = |message_id: &str| {
        json!({
            "Type": "Notification",
            "Message": json!({ "eventType": "TEXT_DELIVERED", "originationMessageId": message_id })
                .to_string()
        })
    };
    let refused = post_json(
        &app,
        "/sms/aws-status-callback/aws-tok-alpha",
        &delivered("aws-mid-beta"),
    )
    .await?;
    assert_eq!(refused.status, StatusCode::FORBIDDEN);
    assert_eq!(read_sms_status(&pool, &aws).await?, "Sent");
    let own = post_json(
        &app,
        "/sms/aws-status-callback/aws-tok-beta",
        &delivered("aws-mid-beta"),
    )
    .await?;
    assert_eq!(own.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &aws).await?, "Delivered");
    // The installation's own token reports on any project's message.
    let aws_2 = store
        .create_sms_log(&sms_of_beta("AWS End User Messaging", "aws-mid-beta-2"))
        .await?;
    let installation = post_json(
        &app,
        "/sms/aws-status-callback/aws-tok-installation",
        &delivered("aws-mid-beta-2"),
    )
    .await?;
    assert_eq!(installation.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &aws_2).await?, "Delivered");

    // Azure Communication Services: alpha's secret changes nothing of beta's message.
    let azure = store
        .create_sms_log(&sms_of_beta("Azure Communication Services", "az-mid-beta"))
        .await?;
    let report = json!([{
        "eventType": "Microsoft.Communication.SMSDeliveryReportReceived",
        "data": { "messageId": "az-mid-beta", "deliveryStatus": "Delivered" }
    }]);
    let other = post_json(&app, "/sms/azure-acs-events/az-sec-alpha", &report).await?;
    assert_eq!(other.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &azure).await?, "Sent");
    let own = post_json(&app, "/sms/azure-acs-events/az-sec-beta", &report).await?;
    assert_eq!(own.status, StatusCode::OK);
    assert_eq!(read_sms_status(&pool, &azure).await?, "Delivered");

    // Sinch: alpha's application hears nothing of beta's call and changes nothing of it.
    let call = store
        .create_call_log(&NewCallLog {
            project_id: Some(beta.to_string()),
            to_number: "+15550101010".to_owned(),
            call_data: json!({ "message": "Beta's database is down." }),
            status: "Calling".to_owned(),
            provider_call_id: Some("sinch-cid-beta".to_owned()),
            ..NewCallLog::default()
        })
        .await?;
    let ace = r#"{"event":"ace","callid":"sinch-cid-beta"}"#;
    let dice = r#"{"event":"dice","callid":"sinch-cid-beta","result":"BUSY"}"#;
    let alpha_app = ("sinch-key-alpha", sinch_secret_alpha.as_str());
    let beta_app = ("sinch-key-beta", sinch_secret_beta.as_str());
    let heard = sinch_voice(&app, ace, alpha_app, "2026-12-15T00:00:00.000Z").await?;
    assert_eq!(heard.status, StatusCode::FORBIDDEN);
    assert!(!heard.text().contains("database is down"));
    let ended = sinch_voice(&app, dice, alpha_app, "2026-12-15T00:00:01.000Z").await?;
    assert_eq!(ended.status, StatusCode::FORBIDDEN);
    assert_eq!(read_call_status(&pool, &call).await?, "Calling");
    let heard = sinch_voice(&app, ace, beta_app, "2026-12-15T00:00:02.000Z").await?;
    assert_eq!(heard.status, StatusCode::OK);
    assert_eq!(
        heard.json()?["instructions"][0]["text"],
        "Beta's database is down."
    );
    let ended = sinch_voice(&app, dice, beta_app, "2026-12-15T00:00:03.000Z").await?;
    assert_eq!(ended.status, StatusCode::OK);
    assert_eq!(read_call_status(&pool, &call).await?, "Busy");
    Ok(())
}

#[tokio::test]
async fn live_pg_global_config_and_workspace_tokens_supply_bot_credentials_without_request_json(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: "cred-enc-key-0123456789abcdef01".to_owned(),
            ..PgServiceConfig::default()
        },
    ));
    let project_id = seed_project(&pool).await?;
    let project_id_str = project_id.to_string();

    let tg_provider =
        FakeProvider::start(StatusCode::OK, r#"{"ok":true,"result":{"message_id":91}}"#).await?;
    let wa_provider =
        FakeProvider::start(StatusCode::OK, r#"{"messages":[{"id":"wamid.db.1"}]}"#).await?;
    let slack_provider = FakeProvider::start(
        StatusCode::OK,
        r#"{"ok":true,"ts":"1700000099.000100","channel":"C99"}"#,
    )
    .await?;
    let teams_provider = FakeProvider::start(StatusCode::CREATED, r#"{"id":"act-db-1"}"#).await?;

    // Update the pre-seeded nil-UUID GlobalConfig row with encrypted Telegram/WhatsApp secrets.
    let gc_table = find_table("GlobalConfig").ok_or("GlobalConfig table missing")?;
    let mut gc_row: PgRow = Map::new();
    gc_row.insert("telegramBotToken".to_owned(), json!("999:DB-TG-TOKEN"));
    gc_row.insert("metaWhatsAppAccessToken".to_owned(), json!("EAAG-DB-TOKEN"));
    gc_row.insert("metaWhatsAppPhoneNumberId".to_owned(), json!("777000111"));
    service
        .update_one_by_id(
            gc_table,
            Uuid::nil(),
            gc_row,
            None,
            &InteractionProps::root(),
        )
        .await?;

    // Seed encrypted WorkspaceProjectAuthToken rows for Slack and MicrosoftTeams.
    let ws_table =
        find_table("WorkspaceProjectAuthToken").ok_or("WorkspaceProjectAuthToken missing")?;
    let mut sl_row: PgRow = Map::new();
    sl_row.insert("projectId".to_owned(), json!(project_id_str));
    sl_row.insert("workspaceType".to_owned(), json!("Slack"));
    sl_row.insert("workspaceProjectId".to_owned(), json!("T12345"));
    sl_row.insert("authToken".to_owned(), json!("xoxb-db-slack-token"));
    sl_row.insert("miscData".to_owned(), json!({}));
    service
        .create(ws_table, sl_row, &InteractionProps::root(), Vec::new())
        .await?;

    let mut tm_row: PgRow = Map::new();
    tm_row.insert("projectId".to_owned(), json!(project_id_str));
    tm_row.insert("workspaceType".to_owned(), json!("MicrosoftTeams"));
    tm_row.insert("workspaceProjectId".to_owned(), json!("tenant-1"));
    tm_row.insert("authToken".to_owned(), json!("teams-db-bot-token"));
    tm_row.insert(
        "miscData".to_owned(),
        json!({ "serviceUrl": teams_provider.base_url }),
    );
    service
        .create(ws_table, tm_row, &InteractionProps::root(), Vec::new())
        .await?;

    // Notice NO tokens are configured on NotificationRouterState at all — every credential
    // must be decrypted live from Postgres via PgNotificationDataStore!
    let state = Arc::new(
        NotificationRouterState {
            telegram_client: Some(Arc::new(TelegramClient::new(&tg_provider.base_url))),
            whatsapp_client: Some(Arc::new(WhatsAppClient::new(&wa_provider.base_url))),
            slack_client: Some(Arc::new(SlackClient::new(&slack_provider.base_url, false))),
            teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
                MicrosoftTeamsCloud::Commercial,
                false,
            ))),
            ..NotificationRouterState::default()
        }
        .with_pg_stores(pool, service, None),
    );
    let app = keyed_router(state);

    // 1. Telegram loads decrypted token from GlobalConfig.
    let tg = post_json(
        &app,
        "/telegram/send",
        &json!({ "to": "-10099", "body": "From PG GlobalConfig" }),
    )
    .await?;
    assert_eq!(tg.status, StatusCode::OK);
    assert_eq!(
        tg_provider.single_request()?.path,
        "/bot999:DB-TG-TOKEN/sendMessage"
    );

    // 2. WhatsApp loads decrypted access token & phone number ID from GlobalConfig.
    let wa = post_json(
        &app,
        "/whatsapp/send",
        &json!({ "to": "+15551110000", "templateName": "alert" }),
    )
    .await?;
    assert_eq!(wa.status, StatusCode::OK);
    let wa_req = wa_provider.single_request()?;
    assert_eq!(wa_req.path, "/v23.0/777000111/messages");
    assert_eq!(
        wa_req.header(header::AUTHORIZATION.as_str()),
        Some("Bearer EAAG-DB-TOKEN")
    );

    // 3. Slack loads decrypted project token from WorkspaceProjectAuthToken.
    let sl = post_json(
        &app,
        "/api/slack/send",
        &json!({
            "projectId": project_id_str,
            "channel": "C99",
            "title": "PG Slack",
            "markdown": "Hello"
        }),
    )
    .await?;
    assert_eq!(sl.status, StatusCode::OK);
    assert_eq!(
        slack_provider
            .single_request()?
            .header(header::AUTHORIZATION.as_str()),
        Some("Bearer xoxb-db-slack-token")
    );

    // 4. Microsoft Teams loads decrypted project token AND serviceUrl from WorkspaceProjectAuthToken!
    let tm = post_json(
        &app,
        "/api/microsoft-teams/send",
        &json!({
            "projectId": project_id_str,
            "conversationId": "19:room@thread",
            "title": "PG Teams",
            "markdown": "Hello"
        }),
    )
    .await?;
    assert_eq!(tm.status, StatusCode::OK);
    assert_eq!(
        teams_provider
            .single_request()?
            .header(header::AUTHORIZATION.as_str()),
        Some("Bearer teams-db-bot-token")
    );

    Ok(())
}

/// A call that holds a code is not logged, so Plivo is given the words kept beside the log, and
/// never the sentence the log has in their place (#16926).
#[tokio::test]
async fn plivo_says_the_words_of_a_call_that_is_not_logged() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let project_id = seed_project(&pool).await?;
    let cache = Arc::new(LocalCacheBackend::new(16));
    let app = keyed_router(Arc::new(
        NotificationRouterState {
            twilio_public_base_url: "https://oneuptime.example.com".to_owned(),
            alt_callback_secrets: AltProviderCallbackSecrets {
                plivo_auth_tokens: vec!["plivo-token".to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            ..NotificationRouterState::default()
        }
        .with_pg_stores(
            pool.clone(),
            service,
            Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
        ),
    ));

    for (is_kept, spoken) in [
        (true, "Your code is 4 8 2 9 1 3"),
        (false, "OneUptime alert notification."),
    ] {
        let call = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CallLog" ("_id", "projectId", "toNumber", "callData", "status",
                   "statusCallbackToken", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, '+15551234567', $3, 'Calling', 'call-token', NOW(), NOW(), 1)"#,
        )
        .bind(call)
        .bind(project_id)
        .bind(json!({ "message": CALL_NOT_LOGGED }))
        .execute(&pool)
        .await?;
        if is_kept {
            let words = json!({ "message": spoken, "language": "en" });
            keep_call_words(cache.as_ref(), call, &words).await?;
        }
        let path = format!("/call/plivo-answer/{call}/call-token");
        let signature = sign_plivo_v3(
            "POST",
            &format!("https://oneuptime.example.com{path}"),
            &BTreeMap::new(),
            "nonce",
            "plivo-token",
        );
        let answer = send(
            &app,
            Request::builder()
                .method("POST")
                .uri(&path)
                .header("x-plivo-signature-v3", &signature)
                .header("x-plivo-signature-v3-nonce", "nonce")
                .body(Body::empty())?,
        )
        .await?;
        assert_eq!(answer.status, StatusCode::OK);
        let xml = answer.text();
        assert!(xml.contains(&format!(">{spoken}</Speak>")), "{xml}");
    }
    Ok(())
}
