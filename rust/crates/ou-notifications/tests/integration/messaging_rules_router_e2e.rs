use crate::router_support;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{TimeZone, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_http_kit::{sign_oneuptime_webhook, AllowlistEntry, SsrfPolicy};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::messaging_push::{
    build_expo_message_json, build_vapid_authorization, can_transition_whatsapp_status,
    encrypt_rfc8291_aes128gcm, is_allowed_web_push_endpoint, is_valid_discord_webhook_url,
    is_valid_telegram_secret_token, parse_unified_push_subscription, scrub_expo_push_tokens,
    scrub_telegram_bot_token, send_discord_webhook, send_signed_webhook, send_unified_push,
    send_web_push, verify_whatsapp_signature, whatsapp_unknown_id_http_status, ExpoPlatform,
    ExpoPushClient, ExpoPushTarget, ExpoRelayOutcome, PushDeliveryLevel, PushEndpointOutcome,
    TelegramClient, UnifiedPushDeviceKeys, WhatsAppClient, WhatsAppDeliveryStatus, WhatsAppSending,
};
use ou_notifications::router::{EmailEventSecrets, NotificationRouterState};
use ou_notifications::rules::{
    does_condition_match, does_condition_value_match, evaluate_merged_page_standing,
    find_cover_page, get_due_repeat_number, get_first_owed_rule_execution,
    get_on_call_page_merge_taken_over_message, get_on_call_page_merged_line, get_repeat_claim_key,
    get_rule_execution_due_after_minutes, is_critical_push_notification,
    is_method_eligible_for_delivery, is_on_call_page_a_cover, is_on_call_page_mergeable,
    is_opted_out, is_rule_fully_executed, take_over_merged_page,
    validate_membership_and_method_owner, validate_repeat_for_channel, ConditionField,
    ConditionType, ConditionValue, FilterMatchMode, NotificationChannel, OnCallMergedPageStanding,
    OnCallPageCoverKind, OnCallPageCoverName, OnCallRuleClaimInFlight, OnCallRuleClaimSettlement,
    OnCallRuleClaimStore, OnCallRunDescriptor, PolicyRunStatus, PushNotificationLevel,
    RestrictionTimes, RestrictionTimesJson, RestrictionType, RuleCondition,
    UserNotificationEventType, UserNotificationMethod, UserNotificationRule,
    UserNotificationRuleEngine, UserNotificationTickInput, UserOnCallPageRecord,
    UserOnCallPageStatus, UserRuleEvaluationPolicy, WorkspaceEventContext, WorkspaceEventKind,
    WorkspaceNotificationRule, WorkspaceNotificationRuleEngine, WorkspacePlatform,
    WorkspaceResourceType,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::teams::{MicrosoftTeamsClient, MicrosoftTeamsCloud};
use ou_notifications::voice_sms::{
    compute_twilio_signature, CallAndSmsGatewayClient, TwilioClient, TwimlStep,
};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn telegram_whatsapp_discord_expo_webpush_unifiedpush_and_signed_webhooks() -> TestResult {
    // 1. Telegram token validation, scrubbing, and mock API
    assert!(is_valid_telegram_secret_token(
        "AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-"
    ));
    assert!(!is_valid_telegram_secret_token("too-short"));
    assert!(!is_valid_telegram_secret_token(
        "bad!chars@in#secret$token%value^here&now"
    ));
    assert_eq!(
        scrub_telegram_bot_token(
            "POST https://api.telegram.org/bot123456:ABC-DEF/sendMessage",
            "123456:ABC-DEF"
        ),
        "POST https://api.telegram.org/bot[REDACTED]/sendMessage"
    );

    // 2. WhatsApp monotonic CAS + 5m/10m unknown ID 503 + signature
    assert!(can_transition_whatsapp_status(
        None,
        WhatsAppDeliveryStatus::Sent
    ));
    assert!(can_transition_whatsapp_status(
        Some(WhatsAppDeliveryStatus::Sent),
        WhatsAppDeliveryStatus::Delivered
    ));
    assert!(can_transition_whatsapp_status(
        Some(WhatsAppDeliveryStatus::Delivered),
        WhatsAppDeliveryStatus::Read
    ));
    assert!(!can_transition_whatsapp_status(
        Some(WhatsAppDeliveryStatus::Read),
        WhatsAppDeliveryStatus::Delivered
    ));
    assert!(!can_transition_whatsapp_status(
        Some(WhatsAppDeliveryStatus::Failed),
        WhatsAppDeliveryStatus::Delivered
    ));
    assert_eq!(
        whatsapp_unknown_id_http_status(60, WhatsAppSending::OnItsWay),
        StatusCode::SERVICE_UNAVAILABLE
    );
    // Node asks Meta again for a status up to 10 minutes old (API/WhatsApp.ts
    // STATUS_SENT_AGAIN_WITHIN_MS), and only while a message is on its way.
    assert_eq!(
        whatsapp_unknown_id_http_status(400, WhatsAppSending::OnItsWay),
        StatusCode::SERVICE_UNAVAILABLE
    );
    assert_eq!(
        whatsapp_unknown_id_http_status(700, WhatsAppSending::OnItsWay),
        StatusCode::OK
    );
    assert_eq!(
        whatsapp_unknown_id_http_status(60, WhatsAppSending::NoneOnItsWay),
        StatusCode::OK
    );

    let wa_body = br#"{"statuses":[]}"#;
    let wa_sig = sign_oneuptime_webhook("wa-secret", wa_body);
    assert!(verify_whatsapp_signature("wa-secret", wa_body, &wa_sig));
    assert!(!verify_whatsapp_signature(
        "wa-secret",
        wa_body,
        "sha256=bad"
    ));

    // 3. Discord URL pin
    assert!(is_valid_discord_webhook_url(
        "https://discord.com/api/webhooks/12345/abcdef"
    ));
    assert!(is_valid_discord_webhook_url(
        "https://discordapp.com/api/webhooks/12345/abcdef"
    ));
    assert!(!is_valid_discord_webhook_url(
        "https://evil.example.com/api/webhooks/12345/abcdef"
    ));

    // 4. Expo token scrubbing & critical vs standard payload
    assert_eq!(
        scrub_expo_push_tokens("failed ExponentPushToken[abc123XYZ_-] device"),
        "failed [push token] device"
    );
    let crit = build_expo_message_json(&ExpoPushTarget {
        to: "ExponentPushToken[tok1]".to_owned(),
        title: "Critical Incident".to_owned(),
        body: "API down".to_owned(),
        level: PushDeliveryLevel::Critical,
        url: Some("https://oneuptime.local/inc/1".to_owned()),
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    });
    assert_eq!(crit["priority"], "high");
    assert_eq!(crit["interruptionLevel"], "critical");
    assert_eq!(crit["channelId"], "oncall_critical");
    let std_msg = build_expo_message_json(&ExpoPushTarget {
        to: "ExponentPushToken[tok2]".to_owned(),
        title: "Info".to_owned(),
        body: "Resolved".to_owned(),
        level: PushDeliveryLevel::Standard,
        url: None,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    });
    assert_eq!(std_msg["channelId"], "oncall_high");

    // 5. Web Push 5-host allowlist + VAPID ES256
    assert!(is_allowed_web_push_endpoint(
        "https://fcm.googleapis.com/fcm/send/abc"
    ));
    assert!(is_allowed_web_push_endpoint(
        "https://updates.push.services.mozilla.com/wpush/v2/abc"
    ));
    assert!(is_allowed_web_push_endpoint(
        "https://web.push.apple.com/QABC"
    ));
    assert!(is_allowed_web_push_endpoint(
        "https://wns2-bn3p.notify.windows.com/w/"
    ));
    assert!(is_allowed_web_push_endpoint(
        "https://android.googleapis.com/gcm/send/abc"
    ));
    assert!(!is_allowed_web_push_endpoint(
        "https://evil.example.com/push"
    ));
    assert!(!is_allowed_web_push_endpoint(
        "http://fcm.googleapis.com/fcm/send/abc"
    ));

    let vapid_pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())?;
    let vapid_hdr = build_vapid_authorization(
        "https://fcm.googleapis.com/fcm/send/abc",
        "mailto:ops@oneuptime.local",
        vapid_pkcs8.as_ref(),
        1_700_000_000,
    )?;
    assert!(vapid_hdr.starts_with("vapid t="));
    assert!(vapid_hdr.contains(", k="));

    // 6. UnifiedPush RFC 8291 + RFC 8188 encrypt & decrypt round-trip!
    let device = UnifiedPushDeviceKeys::generate()?;
    let sub_json = json!({
        "endpoint": "https://ntfy.example.org/up-topic",
        "keys": {
            "p256dh": device.p256dh,
            "auth": device.auth
        }
    })
    .to_string();
    let sub = parse_unified_push_subscription(&sub_json)?;
    let plaintext = br#"{"title":"DB Down","body":"Primary failed over"}"#;
    let encrypted = encrypt_rfc8291_aes128gcm(plaintext, &sub.p256dh, &sub.auth, None)?;
    let decrypted = device.decrypt_rfc8291_aes128gcm(&encrypted)?;
    assert_eq!(decrypted, plaintext);

    // Reject invalid curve point / bad auth length
    assert!(parse_unified_push_subscription(
        &json!({
            "endpoint": "https://ntfy.example.org/up",
            "keys": { "p256dh": "AAAA", "auth": device.auth }
        })
        .to_string()
    )
    .is_err());
    assert!(parse_unified_push_subscription(
        &json!({
            "endpoint": "https://ntfy.example.org/up",
            "keys": { "p256dh": device.p256dh, "auth": "short" }
        })
        .to_string()
    )
    .is_err());

    // Local mock server for Telegram, WhatsApp, Discord, Expo, WebPush, UnifiedPush, Webhooks
    let expo_send_chunks = Arc::new(AtomicUsize::new(0));
    let expo_rcpt_chunks = Arc::new(AtomicUsize::new(0));
    let webhook_hits = Arc::new(AtomicUsize::new(0));
    let ec = Arc::clone(&expo_send_chunks);
    let rc = Arc::clone(&expo_rcpt_chunks);
    let wh = Arc::clone(&webhook_hits);

    let app = Router::new()
        .route(
            "/bot{tok}/sendMessage",
            post(|Json(body): Json<Value>| async move {
                if body.get("parse_mode").and_then(Value::as_str) == Some("Markdown") {
                    // Trigger Markdown -> plain fallback test if needed
                    return (
                        StatusCode::OK,
                        Json(json!({ "ok": true, "result": { "message_id": 77 } })),
                    );
                }
                (
                    StatusCode::OK,
                    Json(json!({ "ok": true, "result": { "message_id": 88 } })),
                )
            }),
        )
        .route(
            "/v23.0/{pn_id}/messages",
            post(|| async {
                (
                    StatusCode::OK,
                    Json(json!({ "messages": [{ "id": "wamid.HBg123" }] })),
                )
            }),
        )
        .route("/discord", post(|| async { StatusCode::NO_CONTENT }))
        .route(
            "/expo/send",
            post(move |Json(batch): Json<Vec<Value>>| {
                let c = Arc::clone(&ec);
                async move {
                    c.fetch_add(1, Ordering::SeqCst);
                    let tickets: Vec<Value> = batch
                        .iter()
                        .enumerate()
                        .map(|(i, _)| json!({ "status": "ok", "id": format!("tkt-{i}") }))
                        .collect();
                    (StatusCode::OK, Json(json!({ "data": tickets })))
                }
            }),
        )
        .route(
            "/expo/relay-410",
            // Node's relay answers (PushNotificationService.getRelayDeviceNotRegisteredAnswer, getRelayExpoRefusalAnswer).
            post(|| async {
                (
                    StatusCode::GONE,
                    Json(json!({ "message": "relay retired", "details": { "error": "DeviceNotRegistered" } })),
                )
            }),
        )
        .route(
            "/expo/relay-422",
            post(|| async {
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    Json(json!({ "message": "bad payload", "details": { "error": "MessageTooBig" } })),
                )
            }),
        )
        .route(
            "/expo/receipts",
            post(move |Json(body): Json<Value>| {
                let r = Arc::clone(&rc);
                async move {
                    r.fetch_add(1, Ordering::SeqCst);
                    let mut map = serde_json::Map::new();
                    if let Some(ids) = body.get("ids").and_then(Value::as_array) {
                        for id in ids {
                            if let Some(s) = id.as_str() {
                                map.insert(s.to_owned(), json!({ "status": "ok" }));
                            }
                        }
                    }
                    (StatusCode::OK, Json(json!({ "data": Value::Object(map) })))
                }
            }),
        )
        .route("/push/ok", post(|| async { StatusCode::CREATED }))
        .route("/push/gone", post(|| async { StatusCode::GONE }))
        .route(
            "/webhook/flaky",
            post(move |headers: HeaderMap, body: Bytes| {
                let h = Arc::clone(&wh);
                async move {
                    let sig = headers
                        .get("x-oneuptime-signature")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    assert_eq!(sig, sign_oneuptime_webhook("wh-secret", &body));
                    let n = h.fetch_add(1, Ordering::SeqCst);
                    if n == 0 {
                        StatusCode::TOO_MANY_REQUESTS
                    } else if n == 1 {
                        StatusCode::INTERNAL_SERVER_ERROR
                    } else {
                        StatusCode::OK
                    }
                }
            }),
        )
        .route("/webhook/bad", post(|| async { StatusCode::BAD_REQUEST }));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let base = format!("http://{addr}");

    // Telegram send
    let tg = TelegramClient::new(&base);
    let tg_id = tg
        .send_message("123:TOKEN", "chat-1", "<b>Incident</b> down", Some("HTML"))
        .await?;
    assert_eq!(tg_id, 88);

    // WhatsApp v23.0 send
    let wa = WhatsAppClient::new(&base);
    let wa_id = wa
        .send_template_message(
            "pn-1",
            "tok-wa",
            "+15551112222",
            "incident_alert",
            "en_US",
            "Alert {{1}} see {{2}}",
            &["title".to_owned(), "link".to_owned()],
            &HashMap::from([
                ("title".to_owned(), "X".repeat(1_200)),
                (
                    "link".to_owned(),
                    "https://oneuptime.local/inc/1".to_owned(),
                ),
            ]),
        )
        .await?;
    assert_eq!(wa_id, "wamid.HBg123");

    // Discord send (non-strict for local mock, strict rejects non-discord host)
    send_discord_webhook(&format!("{base}/discord"), &"D".repeat(3_000), false).await?;
    assert!(send_discord_webhook(&format!("{base}/discord"), "hi", true)
        .await
        .is_err());

    // Expo Push 120 tokens -> 2 chunks (100 + 20) & receipts 350 IDs -> 2 chunks (300 + 50)
    let expo = ExpoPushClient::new(
        format!("{base}/expo/send"),
        format!("{base}/expo/receipts"),
        Some("expo-tok".to_owned()),
    );
    let targets: Vec<ExpoPushTarget> = (0..120)
        .map(|i| ExpoPushTarget {
            to: format!("ExponentPushToken[t{i}]"),
            title: "Alert".to_owned(),
            body: "Body".to_owned(),
            level: PushDeliveryLevel::Critical,
            url: None,
            sound_name: None,
            volume: None,
            platform: ExpoPlatform::Android,
            category_id: None,
            data: BTreeMap::new(),
        })
        .collect();
    let batch_res = expo.send_batch(&targets).await?;
    assert!(matches!(batch_res, ExpoRelayOutcome::Tickets(ref v) if v.len() == 120));
    assert_eq!(expo_send_chunks.load(Ordering::SeqCst), 2);

    let receipt_ids: Vec<String> = (0..350).map(|i| format!("tkt-{i}")).collect();
    let receipts = expo.poll_receipts(&receipt_ids).await?;
    assert_eq!(receipts.len(), 350);
    assert_eq!(expo_rcpt_chunks.load(Ordering::SeqCst), 2);

    // Expo Relay 410 & 422 outcomes
    let expo_410 = ExpoPushClient::new(
        format!("{base}/expo/relay-410"),
        format!("{base}/expo/receipts"),
        None,
    );
    assert!(matches!(
        expo_410.send_batch(&targets[..1]).await?,
        ExpoRelayOutcome::GoneDeactivate(_)
    ));
    let expo_422 = ExpoPushClient::new(
        format!("{base}/expo/relay-422"),
        format!("{base}/expo/receipts"),
        None,
    );
    assert!(matches!(
        expo_422.send_batch(&targets[..1]).await?,
        ExpoRelayOutcome::InvalidPayload(_)
    ));

    // Web Push 201 Delivered & 410 Unverify + allowlist enforcement
    assert_eq!(
        send_web_push(
            &format!("{base}/push/ok"),
            &device.p256dh,
            &device.auth,
            plaintext,
            "mailto:ops@oneuptime.local",
            vapid_pkcs8.as_ref(),
            false
        )
        .await?,
        PushEndpointOutcome::Delivered
    );
    assert_eq!(
        send_web_push(
            &format!("{base}/push/gone"),
            &device.p256dh,
            &device.auth,
            plaintext,
            "mailto:ops@oneuptime.local",
            vapid_pkcs8.as_ref(),
            false
        )
        .await?,
        PushEndpointOutcome::UnverifySubscription
    );
    assert!(send_web_push(
        &format!("{base}/push/ok"),
        &device.p256dh,
        &device.auth,
        plaintext,
        "mailto:ops@oneuptime.local",
        vapid_pkcs8.as_ref(),
        true
    )
    .await
    .is_err());

    // UnifiedPush HTTP send (201 + 410)
    let up_policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
            .into_iter()
            .collect(),
        ..SsrfPolicy::default()
    };
    let sub_ok = parse_unified_push_subscription(
        &json!({
            "endpoint": format!("{base}/push/ok"),
            "keys": { "p256dh": device.p256dh, "auth": device.auth }
        })
        .to_string(),
    )?;
    assert_eq!(
        send_unified_push(
            &up_policy,
            &sub_ok,
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            plaintext,
            "high",
        )
        .await?,
        PushEndpointOutcome::Delivered
    );
    let sub_gone = parse_unified_push_subscription(
        &json!({
            "endpoint": format!("{base}/push/gone"),
            "keys": { "p256dh": device.p256dh, "auth": device.auth }
        })
        .to_string(),
    )?;
    assert_eq!(
        send_unified_push(
            &up_policy,
            &sub_gone,
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
            plaintext,
            "normal",
        )
        .await?,
        PushEndpointOutcome::UnverifySubscription
    );

    // Signed outgoing webhooks: default SSRF policy blocks loopback; allowlisted retries 429/500 & stops on 400
    let default_policy = SsrfPolicy::default();
    assert!(send_signed_webhook(
        &default_policy,
        &format!("{base}/webhook/flaky"),
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some("wh-secret"),
        Some("incident.created"),
        &json!({ "id": "inc-1" }),
        [Duration::from_millis(1), Duration::from_millis(1)],
    )
    .await
    .is_err());

    let mut local_policy = SsrfPolicy::default();
    if let Some(entry) = AllowlistEntry::parse("127.0.0.1") {
        local_policy.allowlist.push(entry);
    }
    let delivered = send_signed_webhook(
        &local_policy,
        &format!("{base}/webhook/flaky"),
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some("wh-secret"),
        Some("incident.created"),
        &json!({ "id": "inc-1" }),
        [Duration::from_millis(1), Duration::from_millis(1)],
    )
    .await?;
    assert!(delivered.delivered);
    assert_eq!(delivered.attempts, 3);
    assert_eq!(webhook_hits.load(Ordering::SeqCst), 3);

    let bad_wh = send_signed_webhook(
        &local_policy,
        &format!("{base}/webhook/bad"),
        vec![IpAddr::V4(Ipv4Addr::LOCALHOST)],
        Some("wh-secret"),
        None,
        &json!({ "id": "inc-2" }),
        [Duration::from_millis(1), Duration::from_millis(1)],
    )
    .await?;
    assert!(!bad_wh.delivered);
    assert_eq!(bad_wh.attempts, 1);
    Ok(())
}

#[tokio::test]
async fn user_and_workspace_notification_rule_engines_all_invariants() -> TestResult {
    // 1. NULL-safe opt-out & push repeat validation
    assert!(!is_opted_out(None));
    assert!(!is_opted_out(Some(false)));
    assert!(is_opted_out(Some(true)));

    assert!(validate_repeat_for_channel(0, NotificationChannel::Sms).is_ok());
    assert!(validate_repeat_for_channel(5, NotificationChannel::Push).is_ok());
    assert!(validate_repeat_for_channel(5, NotificationChannel::Sms).is_err());
    assert!(validate_repeat_for_channel(7, NotificationChannel::Push).is_err());

    assert_eq!(get_due_repeat_number(17, 2, 5), 3);
    assert_eq!(get_due_repeat_number(999, 0, 5), 10); // capped at MAX_NOTIFICATION_REPEATS
    assert_eq!(get_rule_execution_due_after_minutes(2, 5, 3), 17);

    let mut exec_keys = HashSet::from(["r1".to_owned(), get_repeat_claim_key("r1", 1)]);
    assert_eq!(get_first_owed_rule_execution(&exec_keys, "r1", 4), 2);
    assert!(!is_rule_fully_executed(&exec_keys, "r1", 5));
    exec_keys.insert(get_repeat_claim_key("r1", 10));
    assert!(is_rule_fully_executed(&exec_keys, "r1", 5));

    // Critical push DND level: rule can only lower, never raise
    assert!(is_critical_push_notification(
        Some(PushNotificationLevel::Critical),
        true
    ));
    assert!(is_critical_push_notification(None, true));
    assert!(!is_critical_push_notification(
        Some(PushNotificationLevel::Standard),
        true
    ));
    assert!(!is_critical_push_notification(
        Some(PushNotificationLevel::Critical),
        false
    ));

    // 2. UserNotificationRuleEngine: membership, owner guard, unverified admin phone, repeats, fallback, opt-out
    let members = HashSet::from(["user-1".to_owned()]);
    let methods = vec![
        UserNotificationMethod {
            id: "m-push".to_owned(),
            project_id: "proj-1".to_owned(),
            user_id: "user-1".to_owned(),
            channel: NotificationChannel::Push,
            destination: "ExponentPushToken[u1]".to_owned(),
            is_verified: true,
            added_by_admin: false,
            is_critical_alert_enabled: true,
        },
        UserNotificationMethod {
            id: "m-sms-admin".to_owned(),
            project_id: "proj-1".to_owned(),
            user_id: "user-1".to_owned(),
            channel: NotificationChannel::Sms,
            destination: "+15551112222".to_owned(),
            is_verified: false,
            added_by_admin: true,
            is_critical_alert_enabled: false,
        },
        UserNotificationMethod {
            id: "m-other-user".to_owned(),
            project_id: "proj-1".to_owned(),
            user_id: "user-2".to_owned(),
            channel: NotificationChannel::Email,
            destination: "attacker@evil.com".to_owned(),
            is_verified: true,
            added_by_admin: false,
            is_critical_alert_enabled: false,
        },
    ];
    assert!(
        validate_membership_and_method_owner("proj-1", "user-1", &members, &methods[0]).is_ok()
    );
    assert!(
        validate_membership_and_method_owner("proj-1", "user-1", &members, &methods[2]).is_err()
    );
    assert!(
        validate_membership_and_method_owner("proj-1", "outsider", &members, &methods[0]).is_err()
    );
    assert!(is_method_eligible_for_delivery(
        &methods[1],
        UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: true
        }
    ));
    assert!(!is_method_eligible_for_delivery(
        &methods[1],
        UserRuleEvaluationPolicy {
            allow_unverified_admin_added_phone: false
        }
    ));

    let rules = vec![
        UserNotificationRule {
            id: "r-push".to_owned(),
            project_id: "proj-1".to_owned(),
            user_id: "user-1".to_owned(),
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1".to_owned()),
            method_id: "m-push".to_owned(),
            channel: NotificationChannel::Push,
            start_after_minutes: 0,
            repeat_every_minutes: 5,
            push_notification_level: Some(PushNotificationLevel::Critical),
            is_opt_out: None,
        },
        UserNotificationRule {
            id: "r-sms".to_owned(),
            project_id: "proj-1".to_owned(),
            user_id: "user-1".to_owned(),
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1".to_owned()),
            method_id: "m-sms-admin".to_owned(),
            channel: NotificationChannel::Sms,
            start_after_minutes: 0,
            repeat_every_minutes: 0,
            push_notification_level: None,
            is_opt_out: Some(false),
        },
        // Attempted cross-user hijack rule MUST be ignored
        UserNotificationRule {
            id: "r-hijack".to_owned(),
            project_id: "proj-1".to_owned(),
            user_id: "user-1".to_owned(),
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1".to_owned()),
            method_id: "m-other-user".to_owned(),
            channel: NotificationChannel::Email,
            start_after_minutes: 0,
            repeat_every_minutes: 0,
            push_notification_level: None,
            is_opt_out: None,
        },
    ];

    let cache = Arc::new(LocalCacheBackend::new(100));
    let store = OnCallRuleClaimStore::new(Some(cache));
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 1, 10, 0, 0)
        .single()
        .ok_or("t0")?;

    let tick0 = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-1",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 0,
            is_acknowledged: false,
            now: t0,
            project_members: &members,
            rules: &rules,
            methods: &methods,
            fallback_account_email: Some("u1@example.com"),
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert_eq!(tick0.len(), 2);
    assert!(tick0[0].is_critical_push);

    // Same tick again -> atomic claim prevents duplicate send!
    let tick0_dup = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-1",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 1,
            is_acknowledged: false,
            now: t0 + chrono::Duration::minutes(1),
            project_members: &members,
            rules: &rules,
            methods: &methods,
            fallback_account_email: Some("u1@example.com"),
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert!(tick0_dup.is_empty());

    // At minute 17 (missed repeats 1 & 2) -> coalesces to single latest repeat 3!
    let tick17 = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-1",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 17,
            is_acknowledged: false,
            now: t0 + chrono::Duration::minutes(17),
            project_members: &members,
            rules: &rules,
            methods: &methods,
            fallback_account_email: Some("u1@example.com"),
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert_eq!(tick17.len(), 1);
    assert_eq!(tick17[0].claim_key, "r-push:repeat:3");
    assert_eq!(tick17[0].execution_number, 3);

    // Once acknowledged -> repeats stop immediately!
    let tick_ack = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-1",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::IncidentCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 25,
            is_acknowledged: true,
            now: t0 + chrono::Duration::minutes(25),
            project_members: &members,
            rules: &rules,
            methods: &methods,
            fallback_account_email: Some("u1@example.com"),
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert!(tick_ack.is_empty());

    // Zero-rule fallback fires when user has 0 matching rules, EXCEPT when explicitly opted out!
    let fb_no_methods = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-fb-none",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::AlertCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 0,
            is_acknowledged: false,
            now: t0,
            project_members: &members,
            rules: &[],
            methods: &[],
            fallback_account_email: Some("u1@example.com"),
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert!(
        fb_no_methods.is_empty(),
        "Node's chooseFallbackChannels never falls back to account email"
    );

    let fb = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-fb",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::AlertCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 0,
            is_acknowledged: false,
            now: t0,
            project_members: &members,
            rules: &[],
            methods: &methods,
            fallback_account_email: None,
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert!(!fb.is_empty());
    assert!(fb
        .iter()
        .all(|p| p.is_fallback && p.claim_key == "__fallback__"));

    let opt_out_rule = vec![UserNotificationRule {
        id: "r-optout".to_owned(),
        project_id: "proj-1".to_owned(),
        user_id: "user-1".to_owned(),
        event_type: UserNotificationEventType::AlertCreated,
        severity_id: Some("sev-1".to_owned()),
        method_id: "m-push".to_owned(),
        channel: NotificationChannel::Push,
        start_after_minutes: 0,
        repeat_every_minutes: 0,
        push_notification_level: None,
        is_opt_out: Some(true),
    }];
    let suppressed = UserNotificationRuleEngine::plan_due_deliveries(
        &UserNotificationTickInput {
            log_id: "log-optout",
            project_id: "proj-1",
            user_id: "user-1",
            event_type: UserNotificationEventType::AlertCreated,
            severity_id: Some("sev-1"),
            minutes_since_start: 0,
            is_acknowledged: false,
            now: t0,
            project_members: &members,
            rules: &opt_out_rule,
            methods: &methods,
            fallback_account_email: Some("u1@example.com"),
            policy: UserRuleEvaluationPolicy::default(),
        },
        &store,
    );
    assert!(suppressed.is_empty());

    // 3. OnCallRuleClaimsInFlight crash recovery & 2m settlement window
    assert!(store.try_claim("log-crash", "r-x", t0));
    store
        .keep_in_flight(
            "log-crash",
            OnCallRuleClaimInFlight {
                claim_key: "r-x".to_owned(),
                rule_id: "r-x".to_owned(),
                claimed_at_ms: t0.timestamp_millis(),
                owed: false,
            },
        )
        .await;
    // Before 2m -> NotYet
    assert_eq!(
        store
            .settle_in_flight_claim("log-crash", t0 + chrono::Duration::seconds(60), false)
            .await,
        OnCallRuleClaimSettlement::NotYet
    );
    // After 2m with NO notification row written -> GivenBack (claim released!)
    assert_eq!(
        store
            .settle_in_flight_claim("log-crash", t0 + chrono::Duration::seconds(130), false)
            .await,
        OnCallRuleClaimSettlement::GivenBack
    );
    assert!(store.claim_keys("log-crash").is_empty());

    // After 2m WITH a notification row written -> Settled (claim kept!)
    assert!(store.try_claim("log-sent", "r-y", t0));
    store
        .keep_in_flight(
            "log-sent",
            OnCallRuleClaimInFlight {
                claim_key: "r-y".to_owned(),
                rule_id: "r-y".to_owned(),
                claimed_at_ms: t0.timestamp_millis(),
                owed: false,
            },
        )
        .await;
    assert_eq!(
        store
            .settle_in_flight_claim("log-sent", t0 + chrono::Duration::seconds(150), true)
            .await,
        OnCallRuleClaimSettlement::Settled
    );
    assert!(store.claim_keys("log-sent").contains("r-y"));

    // Owed claim is given back immediately without waiting 2m!
    assert!(store.try_claim("log-owed", "r-z", t0));
    store
        .keep_in_flight(
            "log-owed",
            OnCallRuleClaimInFlight {
                claim_key: "r-z".to_owned(),
                rule_id: "r-z".to_owned(),
                claimed_at_ms: t0.timestamp_millis(),
                owed: true,
            },
        )
        .await;
    assert_eq!(
        store
            .settle_in_flight_claim("log-owed", t0 + chrono::Duration::seconds(5), true)
            .await,
        OnCallRuleClaimSettlement::GivenBack
    );

    // 4. Cross-policy OnCallPageMerge & take_over_merged_page
    let policy_run_a = OnCallRunDescriptor {
        execution_log_id: "run-a".to_owned(),
        policy_id: Some("pol-a".to_owned()),
        policy_name: Some("Payments".to_owned()),
        page_again_number: 0,
        triggered_by_user_id: None,
        triggered_by_user_name: None,
        triggered_by_workflow_id: None,
        triggered_by_workflow_name: None,
        is_observer_page: false,
        event_type: UserNotificationEventType::IncidentCreated,
    };
    let policy_run_b = OnCallRunDescriptor {
        execution_log_id: "run-b".to_owned(),
        policy_id: Some("pol-b".to_owned()),
        policy_name: Some("Platform".to_owned()),
        ..policy_run_a.clone()
    };
    assert!(is_on_call_page_mergeable(&policy_run_b));
    assert!(is_on_call_page_a_cover(&policy_run_a));

    let mut page_a = UserOnCallPageRecord {
        user_on_call_log_id: "uocl-a".to_owned(),
        user_id: "user-1".to_owned(),
        record_key: "inc:42".to_owned(),
        status: UserOnCallPageStatus::Executing,
        run_status: PolicyRunStatus::Executing,
        created_at: t0,
        acknowledged_at: None,
        run: policy_run_a,
        executed_claims: HashMap::from([("r-push".to_owned(), t0.timestamp_millis())]),
    };
    let cover = find_cover_page(&policy_run_b, "user-1", "inc:42", &[page_a.clone()])
        .ok_or("expected cover page")?;
    assert_eq!(
        cover.message,
        "Already paged about this by Payments, so not paged again."
    );
    assert_eq!(
        get_on_call_page_merged_line(&OnCallPageCoverName {
            kind: OnCallPageCoverKind::PersonPage,
            name: Some("Jane".to_owned()),
        }),
        "Already paged directly about this by Jane, so not paged again."
    );
    assert_eq!(
        get_on_call_page_merged_line(&OnCallPageCoverName {
            kind: OnCallPageCoverKind::WorkflowPage,
            name: Some("Nightly".to_owned()),
        }),
        "Already paged about this through the workflow Nightly, so not paged again."
    );

    // Standing: Waits while open -> Answered when acknowledged -> TakesOver when escalated
    assert_eq!(
        evaluate_merged_page_standing(Some(&page_a), false).standing,
        OnCallMergedPageStanding::Waits
    );
    page_a.status = UserOnCallPageStatus::Escalated;
    page_a.run_status = PolicyRunStatus::Completed;
    let reading = evaluate_merged_page_standing(Some(&page_a), false);
    assert_eq!(reading.standing, OnCallMergedPageStanding::TakesOver);
    assert_eq!(
        reading.take_over_message.as_deref(),
        Some("Their page from Payments is over, so this policy pages them now.")
    );
    assert!(take_over_merged_page(&store, "uocl-b", &reading));
    assert!(store.claim_keys("uocl-b").contains("r-push"));

    // Cover page error imports NO claims so nothing is missed!
    page_a.status = UserOnCallPageStatus::Error;
    let err_reading = evaluate_merged_page_standing(Some(&page_a), true);
    assert_eq!(err_reading.standing, OnCallMergedPageStanding::TakesOver);
    assert!(err_reading.claims_to_import.is_empty());
    assert_eq!(
        get_on_call_page_merge_taken_over_message(None, true),
        "Their page from another on-call policy is over, so they are paged directly now."
    );

    // 5. RestrictionTimes (both `restrictionType` and legacy `restictionType`, overnight & week-wrap)
    let legacy_daily = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": "2026-01-05T22:00:00Z",
                "endTime": "2026-01-05T06:00:00Z"
            }
        }
    });
    let rt_daily = RestrictionTimes::from_written_json(&legacy_daily, None)?;
    assert_eq!(rt_daily.restriction_type, RestrictionType::Daily);
    assert!(rt_daily.to_api_json()["value"]
        .get("restictionType")
        .is_some());
    assert!(rt_daily.to_database_json()["value"]
        .get("restictionType")
        .is_none());
    // Overnight window 22:00..06:00 includes 23:30 and 02:00, excludes 12:00
    assert!(rt_daily.is_within(
        Utc.with_ymd_and_hms(2026, 1, 5, 23, 30, 0)
            .single()
            .ok_or("d1")?
    ));
    assert!(rt_daily.is_within(
        Utc.with_ymd_and_hms(2026, 1, 6, 2, 0, 0)
            .single()
            .ok_or("d2")?
    ));
    assert!(!rt_daily.is_within(
        Utc.with_ymd_and_hms(2026, 1, 6, 12, 0, 0)
            .single()
            .ok_or("d3")?
    ));

    // Disagreement disambiguated by current_type, refused without current_type
    let disagree = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "None",
            "restictionType": "Daily",
            "dayRestrictionTimes": {
                "startTime": "2026-01-05T09:00:00Z",
                "endTime": "2026-01-05T17:00:00Z"
            }
        }
    });
    assert!(RestrictionTimes::from_written_json(&disagree, None).is_err());
    assert_eq!(
        RestrictionTimes::from_written_json(&disagree, Some(RestrictionType::Daily))?
            .restriction_type,
        RestrictionType::None
    );

    // Weekly week-wrapping Friday 18:00 -> Monday 08:00
    let weekly_json = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Friday",
                "endDay": "Monday",
                "startTime": "2026-01-02T18:00:00Z",
                "endTime": "2026-01-05T08:00:00Z"
            }]
        }
    });
    let rt_weekly = RestrictionTimes::from_written_json(&weekly_json, None)?;
    // Saturday noon is inside Fri 18:00 -> Mon 08:00; Wednesday noon is outside.
    assert!(rt_weekly.is_within(
        Utc.with_ymd_and_hms(2026, 1, 3, 12, 0, 0)
            .single()
            .ok_or("w1")?
    ));
    assert!(!rt_weekly.is_within(
        Utc.with_ymd_and_hms(2026, 1, 7, 12, 0, 0)
            .single()
            .ok_or("w2")?
    ));

    // 6. WorkspaceNotificationRuleEngine matching, dedup, create channel, & threading
    assert!(does_condition_match(
        &["7".to_owned()],
        ConditionType::EqualTo,
        &["07".to_owned()]
    ));
    assert!(does_condition_match(
        &["10".to_owned()],
        ConditionType::GreaterThan,
        &["2".to_owned()]
    ));
    assert!(does_condition_match(
        &["a".to_owned(), "b".to_owned()],
        ConditionType::ContainsAll,
        &["a".to_owned(), "b".to_owned()]
    ));
    assert!(does_condition_match(
        &["prod-api".to_owned()],
        ConditionType::StartsWith,
        &["prod".to_owned()]
    ));
    assert!(does_condition_match(
        &["prod-api".to_owned()],
        ConditionType::EndsWith,
        &["api".to_owned()]
    ));
    assert!(does_condition_match(&[], ConditionType::IsEmpty, &[]));
    assert!(does_condition_match(
        &["x".to_owned()],
        ConditionType::IsNotEmpty,
        &[]
    ));
    // As in Node, only the text `true` (`false`) is true (false): a list never is.
    assert!(!does_condition_match(
        &["true".to_owned()],
        ConditionType::True,
        &[]
    ));
    assert!(does_condition_value_match(
        Some(&ConditionValue::Text("true".to_owned())),
        ConditionType::True,
        Some(&ConditionValue::List(Vec::new()))
    ));
    assert!(does_condition_value_match(
        Some(&ConditionValue::Text("false".to_owned())),
        ConditionType::False,
        Some(&ConditionValue::List(Vec::new()))
    ));

    let ws_rules = vec![
        WorkspaceNotificationRule {
            id: "ws-1".to_owned(),
            project_id: "proj-1".to_owned(),
            platform: WorkspacePlatform::Slack,
            resource_type: WorkspaceResourceType::Incident,
            enabled_events: vec![WorkspaceEventKind::Created, WorkspaceEventKind::NotePosted],
            match_mode: FilterMatchMode::All,
            conditions: vec![
                RuleCondition {
                    field: ConditionField::SeverityId,
                    condition: ConditionType::EqualTo,
                    values: vec!["sev-crit".to_owned()],
                },
                RuleCondition {
                    field: ConditionField::LabelIds,
                    condition: ConditionType::ContainsAny,
                    values: vec!["payments".to_owned()],
                },
            ],
            target_channel_ids: vec!["C-INCIDENTS".to_owned()],
            create_new_channel: true,
            new_channel_prefix: Some("inc".to_owned()),
            post_updates_in_thread: true,
            restriction_times: Some(RestrictionTimesJson(weekly_json)),
        },
        WorkspaceNotificationRule {
            id: "ws-2".to_owned(),
            project_id: "proj-1".to_owned(),
            platform: WorkspacePlatform::Slack,
            resource_type: WorkspaceResourceType::Incident,
            enabled_events: vec![WorkspaceEventKind::NotePosted],
            match_mode: FilterMatchMode::Any,
            conditions: vec![],
            target_channel_ids: vec!["C-INCIDENTS".to_owned()],
            create_new_channel: false,
            new_channel_prefix: None,
            post_updates_in_thread: true,
            restriction_times: None,
        },
    ];

    let sat_noon = Utc
        .with_ymd_and_hms(2026, 1, 3, 12, 0, 0)
        .single()
        .ok_or("s")?;
    let ctx_created = WorkspaceEventContext {
        project_id: "proj-1".to_owned(),
        resource_type: WorkspaceResourceType::Incident,
        resource_id: "42".to_owned(),
        event_kind: WorkspaceEventKind::Created,
        occurred_at: sat_noon,
        title: "Payments outage".to_owned(),
        description: "500s on checkout".to_owned(),
        severity_id: Some("sev-crit".to_owned()),
        state_id: Some("st-open".to_owned()),
        label_ids: vec!["payments".to_owned()],
        monitor_ids: vec![],
        on_call_policy_ids: vec![],
        is_private: false,
        existing_threads: HashMap::new(),
    };
    let created_actions = WorkspaceNotificationRuleEngine::plan_actions(&ws_rules, &ctx_created)?;
    assert_eq!(created_actions.len(), 2);
    assert_eq!(
        created_actions[0].channel_id.as_deref(),
        Some("C-INCIDENTS")
    );
    assert_eq!(
        created_actions[1].create_channel_name.as_deref(),
        Some("inc-42")
    );

    // NotePosted deduplicates C-INCIDENTS across ws-1 & ws-2 and threads onto existing_threads!
    let mut ctx_note = ctx_created;
    ctx_note.event_kind = WorkspaceEventKind::NotePosted;
    ctx_note.existing_threads.insert(
        (WorkspacePlatform::Slack, "C-INCIDENTS".to_owned()),
        "1700000000.000100".to_owned(),
    );
    let note_actions = WorkspaceNotificationRuleEngine::plan_actions(&ws_rules, &ctx_note)?;
    assert_eq!(note_actions.len(), 1);
    assert_eq!(note_actions[0].matched_rule_ids, vec!["ws-1", "ws-2"]);
    assert_eq!(
        note_actions[0].thread_ts.as_deref(),
        Some("1700000000.000100")
    );
    Ok(())
}

#[derive(Debug)]
struct OkMailTransport;

#[async_trait::async_trait]
impl MailTransport for OkMailTransport {
    fn provider_name(&self) -> &'static str {
        "MockMail"
    }

    async fn send_mail(&self, _message: &EmailMessage) -> Result<Option<String>, EmailError> {
        Ok(Some("mail-ok-1".to_owned()))
    }
}

async fn send_json(
    app: &Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let req = Request::builder()
        .method("POST")
        .uri(uri)
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))?;
    let resp = app.clone().oneshot(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let val = serde_json::from_slice(&bytes)
        .unwrap_or(Value::String(String::from_utf8_lossy(&bytes).into_owned()));
    Ok((status, val))
}

/// A Telegram webhook secret as Node mints one: 32 to 100 characters of `[A-Za-z0-9_-]`.
const TELEGRAM_SECRET: &str = "tg_secret_0123456789abcdefghijklmnop";

#[tokio::test]
async fn complete_axum_notification_router_both_prefixes_and_workspace_routes() -> TestResult {
    // Local mock upstream provider HTTP server
    let mock_upstream = Router::new()
        .route(
            "/2010-04-01/Accounts/{sid}/Messages.json",
            post(|| async { (StatusCode::CREATED, Json(json!({ "sid": "SM-R1" }))) }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/Calls.json",
            post(|| async { (StatusCode::CREATED, Json(json!({ "sid": "CA-R1" }))) }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/AvailablePhoneNumbers/{c}/Local.json",
            get(|| async { Json(json!({ "available_phone_numbers": [] })) }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers.json",
            post(|| async {
                Json(json!({ "sid": "PN-R1", "phone_number": "+1555", "friendly_name": "Test" }))
            }),
        )
        .route(
            "/2010-04-01/Accounts/{sid}/IncomingPhoneNumbers/{id}",
            axum::routing::delete(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            "/gateway",
            post(|| async { Json(json!({ "id": "gw-r1" })) }),
        )
        .route(
            "/bot{tok}/sendMessage",
            post(|| async { Json(json!({ "ok": true, "result": { "message_id": 12 } })) }),
        )
        .route(
            "/v23.0/{id}/messages",
            post(|| async { Json(json!({ "messages": [{ "id": "wamid.R1" }] })) }),
        )
        .route("/webhook-sink", post(|| async { StatusCode::OK }))
        .route(
            "/expo/send",
            post(|| async { Json(json!({ "data": [{ "status": "ok", "id": "t1" }] })) }),
        )
        .route(
            "/expo/receipts",
            post(|| async { Json(json!({ "data": { "t1": { "status": "ok" } } })) }),
        )
        .route(
            "/chat.postMessage",
            post(|| async { Json(json!({ "ok": true, "ts": "123.456", "channel": "C1" })) }),
        )
        .route(
            "/v3/conversations/{c}/activities",
            post(|| async { (StatusCode::CREATED, Json(json!({ "id": "act-r1" }))) }),
        )
        .route("/teams-wh", post(|| async { StatusCode::OK }))
        .fallback(any(|| async { StatusCode::OK }));

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, mock_upstream).await;
    });
    let base = format!("http://{addr}");

    let mut wh_policy = SsrfPolicy::default();
    if let Some(entry) = AllowlistEntry::parse("127.0.0.1") {
        wh_policy.allowlist.push(entry);
    }

    let mut gw = CallAndSmsGatewayClient::new(format!("{base}/gateway"), "gw-sec");
    gw.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];

    let auth = router_support::TestAuthFixture::build()?;
    let owner_bearer = format!("Bearer {}", auth.owner_token);
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);
    let state = NotificationRouterState {
        mail_transport: Some(Arc::new(OkMailTransport)),
        twilio_client: Some(Arc::new(TwilioClient::new(
            "AC123",
            "twilio-auth",
            "+15550001111",
            Some(base.clone()),
        ))),
        twilio_webhook_auth_token: Some("twilio-auth".to_owned()),
        twilio_callback_token: Some("cb-tok".to_owned()),
        keypad_signing_secret: "test-keypad-secret".to_owned(),
        gateway_client: Some(Arc::new(gw)),
        gateway_callback_token: Some("gw-cb-tok".to_owned()),
        telegram_client: Some(Arc::new(TelegramClient::new(&base))),
        telegram_bot_token: Some("123:TOK".to_owned()),
        telegram_webhook_secret: Some(TELEGRAM_SECRET.to_owned()),
        whatsapp_client: Some(Arc::new(WhatsAppClient::new(&base))),
        whatsapp_access_token: Some("tok".to_owned()),
        whatsapp_phone_number_id: Some("pn1".to_owned()),
        whatsapp_app_secret: Some("wa-sec".to_owned()),
        whatsapp_verify_token: Some("wa-verify".to_owned()),
        expo_client: Some(Arc::new(ExpoPushClient::new(
            format!("{base}/expo/send"),
            format!("{base}/expo/receipts"),
            Some("expo-tok".to_owned()),
        ))),
        push_relay_server_enabled: true,
        slack_client: Some(Arc::new(SlackClient::new(&base, false))),
        slack_signing_secret: Some("slack-sec".to_owned()),
        slack_bot_token: Some("xoxb-1".to_owned()),
        teams_client: Some(Arc::new(MicrosoftTeamsClient::new(
            MicrosoftTeamsCloud::Commercial,
            false,
        ))),
        teams_bot_token: Some("btok".to_owned()),
        email_event_secrets: EmailEventSecrets {
            postmark_basic_username: Some("pmu".to_owned()),
            postmark_basic_password: Some("pmp".to_owned()),
            mailgun_signing_key: Some("mgk".to_owned()),
            ..EmailEventSecrets::default()
        },
        webhook_ssrf_policy: wh_policy,
        webhook_retry_delays: [Duration::from_millis(1), Duration::from_millis(1)],
        ..NotificationRouterState::default()
    }
    .with_auth_resolver(Arc::clone(&auth.resolver) as _);

    let app = router_support::keyed_router(Arc::new(state));

    // Verify BOTH `/` and `/api/notification` prefixes! Twilio is given the public
    // URL, where `/api/notification` is served as `/notification`.
    for (prefix, public_prefix) in [("", ""), ("/api/notification", "/notification")] {
        // Mounted at both prefixes: with no mail service set up, it is refused there.
        let (st, v) = send_json(
            &app,
            &format!("{prefix}/email/send"),
            json!({ "toEmail": "a@b.com", "subject": "Hi", "body": "Hello" }),
        )
        .await?;
        assert_eq!(
            st,
            StatusCode::INTERNAL_SERVER_ERROR,
            "prefix={prefix} body={v}"
        );

        let smtp_reply = router_support::post_json_with_headers(
            &app,
            &format!("{prefix}/smtp-config/test"),
            &[
                ("authorization", &owner_bearer),
                ("tenantid", &auth.project_id),
            ],
            &json!({
                "toEmail": "a@b.com",
                "fromEmail": "noreply@oneuptime.local",
                "subject": "SMTP Test"
            }),
        )
        .await?;
        assert_eq!(smtp_reply.status, StatusCode::OK);

        // The broadcast is a master admin's: without a session, nothing is sent.
        let (st, v) = send_json(
            &app,
            &format!("{prefix}/broadcast-email/send-test"),
            json!({ "subject": "News", "message": "Hi", "testEmail": "u1@b.com" }),
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        assert_eq!(v["message"], "Unauthorized: Access token is required.");

        // Postmark email event webhook
        let pm_req = Request::builder()
            .method("POST")
            .uri(format!("{prefix}/email/events/postmark"))
            .header(
                "authorization",
                format!("Basic {}", STANDARD.encode("pmu:pmp")),
            )
            .body(Body::from(r#"{"RecordType":"Bounce"}"#))?;
        assert_eq!(app.clone().oneshot(pm_req).await?.status(), StatusCode::OK);

        // SMS & Call & TwiML & Gather
        let (st, _) = send_json(
            &app,
            &format!("{prefix}/sms/send"),
            json!({ "to": "+15551112222", "body": "Alert!" }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = send_json(
            &app,
            &format!("{prefix}/call/make-call"),
            json!({
                "to": "+15551112222",
                "steps": [{ "type": "say", "message": "Hello" }]
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = send_json(
            &app,
            &format!("{prefix}/call/twiml"),
            json!({ "steps": [TwimlStep::Hangup] }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let mut answers = serde_json::Map::new();
        answers.insert("1".to_owned(), json!({ "sayMessage": "Acknowledged." }));
        answers.insert("default".to_owned(), json!({ "sayMessage": "Done." }));
        let item_id = format!("tl-{}", if prefix.is_empty() { "root" } else { "api" });
        let kt = ou_notifications::router::sign_on_call_keypad_token(
            "test-keypad-secret",
            &item_id,
            &answers,
            None,
            None,
            Utc::now(),
        )
        .ok_or("failed to sign keypad token")?;
        let gather_path = format!("{prefix}/call/gather-input/{item_id}?token={kt}");
        let gather_public_path = format!("{public_prefix}/call/gather-input/{item_id}?token={kt}");
        let gather_params = BTreeMap::from([("Digits".to_owned(), vec!["1".to_owned()])]);
        let gather_sig = compute_twilio_signature(
            "twilio-auth",
            &format!("https://oneuptime.local{gather_public_path}"),
            &gather_params,
        );
        let gather_req = Request::builder()
            .method("POST")
            .uri(&gather_path)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("x-twilio-signature", gather_sig)
            .body(Body::from("Digits=1"))?;
        assert_eq!(
            app.clone().oneshot(gather_req).await?.status(),
            StatusCode::OK
        );

        // Twilio signed status callback
        let cb_path = "/sms/status-callback/cb-tok";
        let cb_form = "MessageSid=SM1&MessageStatus=delivered";
        let cb_params = BTreeMap::from([
            ("MessageSid".to_owned(), vec!["SM1".to_owned()]),
            ("MessageStatus".to_owned(), vec!["delivered".to_owned()]),
        ]);
        let tw_sig = compute_twilio_signature(
            "twilio-auth",
            &format!("https://oneuptime.local{public_prefix}{cb_path}"),
            &cb_params,
        );
        let tw_req = Request::builder()
            .method("POST")
            .uri(format!("{prefix}{cb_path}"))
            .header("x-twilio-signature", tw_sig)
            .body(Body::from(cb_form))?;
        assert_eq!(app.clone().oneshot(tw_req).await?.status(), StatusCode::OK);

        // Incoming call webhook
        let inc_path = "/incoming-call/webhook";
        let inc_sig = compute_twilio_signature(
            "twilio-auth",
            &format!("https://oneuptime.local{public_prefix}{inc_path}"),
            &BTreeMap::new(),
        );
        let inc_req = Request::builder()
            .method("POST")
            .uri(format!("{prefix}{inc_path}"))
            .header("x-twilio-signature", inc_sig)
            .body(Body::empty())?;
        assert_eq!(app.clone().oneshot(inc_req).await?.status(), StatusCode::OK);

        // Call & SMS Gateway send, test & signed status callback
        let (st, _) = send_json(
            &app,
            &format!("{prefix}/call-and-sms-gateway/send"),
            json!({ "event": "sms", "id": "g1", "to": "+1555", "message": "Hi" }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = send_json(
            &app,
            &format!("{prefix}/call-and-sms-gateway/test"),
            json!({ "event": "sms", "id": "g2", "message": "Test" }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let gw_body = br#"{"status":"delivered"}"#;
        let gw_cb_req = Request::builder()
            .method("POST")
            .uri(format!(
                "{prefix}/call-and-sms-gateway/status-callback/gw-cb-tok"
            ))
            .header(
                "x-oneuptime-signature",
                sign_oneuptime_webhook("gw-sec", gw_body),
            )
            .body(Body::from(&gw_body[..]))?;
        assert_eq!(
            app.clone().oneshot(gw_cb_req).await?.status(),
            StatusCode::OK
        );

        // Phone numbers (project-member authenticated)
        let ph_headers = [
            ("authorization", owner_bearer.as_str()),
            ("tenantid", auth.project_id.as_str()),
        ];
        assert_eq!(
            router_support::post_json_with_headers(
                &app,
                &format!("{prefix}/phone-number/search"),
                &ph_headers,
                &json!({ "countryCode": "US" }),
            )
            .await?
            .status,
            StatusCode::OK
        );
        assert_eq!(
            router_support::post_json_with_headers(
                &app,
                &format!("{prefix}/phone-number/purchase"),
                &ph_headers,
                &json!({ "phoneNumber": "+1555" }),
            )
            .await?
            .status,
            StatusCode::OK
        );
        assert_eq!(
            router_support::post_json_with_headers(
                &app,
                &format!("{prefix}/phone-number/release"),
                &ph_headers,
                &json!({ "phoneNumberId": "PN-R1" }),
            )
            .await?
            .status,
            StatusCode::OK
        );

        // Telegram send + webhook
        let (st, _) = send_json(
            &app,
            &format!("{prefix}/telegram/send"),
            json!({ "chat_id": "1", "text": "Hi" }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let tg_wh = Request::builder()
            .method("POST")
            .uri(format!("{prefix}/telegram/webhook"))
            .header("content-type", "application/json")
            .header("x-telegram-bot-api-secret-token", TELEGRAM_SECRET)
            .body(Body::from(r#"{"update_id":42}"#))?;
        assert_eq!(app.clone().oneshot(tg_wh).await?.status(), StatusCode::OK);

        // WhatsApp send + GET verify + POST status event
        let (st, _) = send_json(
            &app,
            &format!("{prefix}/whatsapp/send"),
            json!({
                "to": "+1555",
                "template_name": "alert",
                "language_code": "en_US",
                "template_text": "Hi {{1}}",
                "ordered_param_names": ["a"],
                "variables": { "a": "ok" }
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let wa_get = Request::builder()
            .method("GET")
            .uri(format!(
                "{prefix}/whatsapp/webhook?hub.mode=subscribe&hub.verify_token=wa-verify&hub.challenge=12345"
            ))
            .body(Body::empty())?;
        assert_eq!(app.clone().oneshot(wa_get).await?.status(), StatusCode::OK);

        let wa_ev = br#"{"object":"whatsapp_business_account","entry":[{"changes":[{"value":{"statuses":[{"id":"wamid.R1","status":"delivered"}]}}]}]}"#;
        let wa_post = Request::builder()
            .method("POST")
            .uri(format!("{prefix}/whatsapp/webhook"))
            .header(
                "x-hub-signature-256",
                sign_oneuptime_webhook("wa-sec", wa_ev),
            )
            .body(Body::from(&wa_ev[..]))?;
        let wa_resp = app.clone().oneshot(wa_post).await?;
        assert_eq!(wa_resp.status(), StatusCode::OK);
        let wa_body = wa_resp.into_body().collect().await?.to_bytes();
        let wa_ack: Value = serde_json::from_slice(&wa_body)?;
        // The send above logged wamid.R1 as sent; Meta's delivery status advances it.
        assert_eq!(wa_ack, json!({ "ok": true, "updated": 1 }));

        // Outgoing signed webhook
        let (st, _) = send_json(
            &app,
            &format!("{prefix}/webhook/send"),
            json!({
                "url": format!("{base}/webhook-sink"),
                "secret": "s1",
                "payload": { "ok": true }
            }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        // Push relay send & receipts
        let (st, v) = send_json(
            &app,
            &format!("{prefix}/push-relay/send"),
            json!({ "to": "ExponentPushToken[a]", "title": "T", "body": "B" }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, json!({ "success": true, "receiptId": "t1" }));
        let (st, v) = send_json(
            &app,
            &format!("{prefix}/push-relay/receipts"),
            json!({ "ids": ["t1"] }),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(v, json!({ "receipts": { "t1": { "status": "ok" } } }));

        // Server test send (email & sms, master-admin authenticated)
        let ma_headers = [("authorization", ma_bearer.as_str())];
        assert_eq!(
            router_support::post_json_with_headers(
                &app,
                &format!("{prefix}/server-test/email"),
                &ma_headers,
                &json!({ "toEmail": "admin@example.com" }),
            )
            .await?
            .status,
            StatusCode::OK
        );
        assert_eq!(
            router_support::post_json_with_headers(
                &app,
                &format!("{prefix}/server-test/sms"),
                &ma_headers,
                &json!({ "toPhone": "+15551112222" }),
            )
            .await?
            .status,
            StatusCode::OK
        );
    }

    // Workspace routes: /api/slack/*, /api/microsoft-bot/*, /api/microsoft-teams/*
    let ts_now = Utc::now().timestamp().to_string();
    let slack_body = br#"{"type":"url_verification","challenge":"ch-99"}"#;
    let mut smac = Hmac::<Sha256>::new_from_slice(b"slack-sec")?;
    smac.update(format!("v0:{ts_now}:").as_bytes());
    smac.update(slack_body);
    let slack_sig = format!("v0={}", hex::encode(smac.finalize().into_bytes()));

    let sl_ev = Request::builder()
        .method("POST")
        .uri("/api/slack/events")
        .header("x-slack-request-timestamp", &ts_now)
        .header("x-slack-signature", &slack_sig)
        .body(Body::from(&slack_body[..]))?;
    let sl_resp = app.clone().oneshot(sl_ev).await?;
    assert_eq!(sl_resp.status(), StatusCode::OK);

    let sl_act = Request::builder()
        .method("POST")
        .uri("/api/slack/actions")
        .header("x-slack-request-timestamp", &ts_now)
        .header("x-slack-signature", &slack_sig)
        .body(Body::from(&slack_body[..]))?;
    assert_eq!(app.clone().oneshot(sl_act).await?.status(), StatusCode::OK);

    let (st, _) = send_json(
        &app,
        "/api/slack/send",
        json!({
            "channel": "C1",
            "title": "Alert",
            "markdown": "**Down**"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    // /api/microsoft-bot/messages without verifier returns 503
    let (st, _) = send_json(
        &app,
        "/api/microsoft-bot/messages",
        json!({ "channelId": "msteams" }),
    )
    .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // /api/microsoft-teams/send & /api/microsoft-teams/webhook
    let (st, _) = send_json(
        &app,
        "/api/microsoft-teams/send",
        json!({
            "service_url": base,
            "conversation_id": "conv-1",
            "title": "Alert",
            "markdown": "Down"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _) = send_json(
        &app,
        "/api/microsoft-teams/webhook",
        json!({
            "webhook_url": format!("{base}/teams-wh"),
            "title": "Alert",
            "markdown": "Down"
        }),
    )
    .await?;
    assert_eq!(st, StatusCode::OK);
    Ok(())
}
