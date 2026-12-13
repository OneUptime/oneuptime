//! Comprehensive error-path, validation, and boundary coverage saturation suite
//! for `ou-notifications` across all 7 modules (`email`, `voice_sms`, `messaging_push`,
//! `slack`, `teams`, `rules`, `router`).

mod router_support;

use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::http::{HeaderValue, Request, StatusCode};
use axum::response::IntoResponse;
use axum::routing::{any, get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{Duration as ChronoDuration, Utc};
use ou_markdown::parse_inline_image_data_uri;
use ou_notifications::email::{
    verify_amazon_sns_event, AmazonSesTransport, EmailMessage, EmailTemplateEngine, HttpMailApi,
    MailTransport, MailgunTransport, MicrosoftGraphTransport, PostmarkTransport, ResendTransport,
    SendGridTransport,
};
use ou_notifications::messaging_push::{
    encrypt_rfc8291_aes128gcm, parse_unified_push_subscription, send_discord_webhook,
    send_unified_push, send_web_push, ExpoPlatform, ExpoPushClient, ExpoPushTarget,
    PushDeliveryLevel, TelegramClient, UnifiedPushDeviceKeys, UnifiedPushSubscription,
    WhatsAppClient,
};
use ou_notifications::router::NotificationRouterState;
use ou_notifications::rules::{
    does_condition_match, evaluate_merged_page_standing, find_cover_page,
    get_on_call_page_cover_name, validate_repeat_for_channel, ConditionField, ConditionType,
    FilterMatchMode, NotificationChannel, OnCallMergedPageStanding, OnCallPageCoverKind,
    OnCallRuleClaimStore, OnCallRunDescriptor, PolicyRunStatus, RestrictionTimes, RuleCondition,
    UserNotificationEventType, UserOnCallPageRecord, UserOnCallPageStatus, WorkspaceEventContext,
    WorkspaceEventKind, WorkspaceNotificationRule, WorkspaceNotificationRuleEngine,
    WorkspacePlatform, WorkspaceResourceType,
};
use ou_notifications::slack::{build_slack_blocks, SlackBlockInput, SlackClient};
use ou_notifications::teams::{
    build_adaptive_card_v15, BotFrameworkTokenVerifier, MicrosoftTeamsClient, MicrosoftTeamsCloud,
    MicrosoftTeamsServiceUrl, TeamsCardButton,
};
use ou_notifications::voice_sms::{
    build_twiml_for_call, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, TelephonyProviderKind, TwilioClient,
    TwimlStep,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

fn base_email() -> EmailMessage {
    EmailMessage {
        to: "bob@example.com".to_owned(),
        cc: Vec::new(),
        from_email: "alerts@oneuptime.local".to_owned(),
        from_name: Some("Alerts".to_owned()),
        reply_to: None,
        subject: "Subject".to_owned(),
        html: "<p>Hi</p>".to_owned(),
        text: Some("Hi".to_owned()),
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    }
}

#[tokio::test]
async fn router_unconfigured_503_and_error_paths() -> TestResult {
    let state = Arc::new(NotificationRouterState::default());
    let dbg = format!("{state:?}");
    assert!(dbg.contains("NotificationRouterState"));

    let app = router_support::keyed_router(state);

    let post_503_routes: Vec<(&str, Value)> = vec![
        (
            "/email/send",
            json!({ "to": "a@b.c", "from_email": "f@b.c", "subject": "s", "html": "<p>h</p>" }),
        ),
        (
            "/smtp-config/test",
            json!({ "to": "a@b.c", "from_email": "f@b.c", "subject": "s" }),
        ),
        (
            "/broadcast-email/send",
            json!({ "recipients": ["a@b.c"], "from_email": "f@b.c", "subject": "s", "html": "<p>h</p>" }),
        ),
        ("/sms/send", json!({ "to": "+1555", "message": "hi" })),
        ("/call/make-call", json!({ "to": "+1555", "message": "hi" })),
        (
            "/call-and-sms-gateway/send",
            json!({ "event": "sms", "to": "+1555", "message": "hi" }),
        ),
        ("/call-and-sms-gateway/test", json!({})),
        ("/phone-number/search", json!({ "country_code": "US" })),
        (
            "/phone-number/purchase",
            json!({ "phone_number": "+15550001111" }),
        ),
        (
            "/phone-number/release",
            json!({ "incoming_number_sid": "PN123" }),
        ),
        ("/telegram/send", json!({ "chat_id": "123", "text": "hi" })),
        ("/whatsapp/send", json!({ "to": "+1555", "body": "hi" })),
        (
            "/server-test/send",
            json!({ "to": "a@b.c", "from_email": "f@b.c", "subject": "s", "html": "<p>h</p>" }),
        ),
        (
            "/api/slack/send",
            json!({ "auth_token": "xoxb-1", "channel": "C1", "text": "hi" }),
        ),
        (
            "/api/microsoft-teams/send",
            json!({ "access_token": "tok", "service_url": "https://smba.trafficmanager.net/amer/", "conversation_id": "c1", "title": "t", "markdown": "hi" }),
        ),
        (
            "/api/microsoft-teams/webhook",
            json!({ "webhook_url": "https://prod.webhook.office.com/x", "title": "t", "markdown": "b" }),
        ),
    ];

    for (path, payload) in post_503_routes {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(payload.to_string()))?;
        let resp = app.clone().oneshot(req).await?;
        assert!(
            resp.status() == StatusCode::SERVICE_UNAVAILABLE || resp.status().is_client_error(),
            "unexpected status {} for unconfigured route {path}",
            resp.status()
        );
    }

    let state_with_secrets = NotificationRouterState {
        telegram_webhook_secret: Some("tg-sec".to_owned()),
        whatsapp_app_secret: Some("wa-sec".to_owned()),
        slack_signing_secret: Some("slack-sec".to_owned()),
        ..Default::default()
    };
    let app_sec = router_support::keyed_router(Arc::new(state_with_secrets));

    for (path, body) in [
        ("/email/events/sendgrid", json!({})),
        ("/email/events/mailgun", json!({})),
        ("/email/events/postmark", json!({})),
        ("/email/events/resend", json!({})),
        ("/email/events/ses", json!({})),
        ("/email/events/unknown", json!({})),
        ("/call-and-sms-gateway/status-callback/tok1", json!({})),
        ("/telegram/webhook", json!({})),
        ("/whatsapp/webhook", json!({})),
        ("/api/slack/events", json!({})),
        ("/api/slack/actions", json!({})),
        ("/api/microsoft-bot/messages", json!({})),
    ] {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let resp = app_sec.clone().oneshot(req).await?;
        assert!(
            resp.status().is_client_error() || resp.status().is_server_error(),
            "expected error status for {path}, got {}",
            resp.status()
        );
    }

    let req = Request::builder()
        .method("GET")
        .uri("/whatsapp/webhook?hub.mode=subscribe&hub.verify_token=wrong&hub.challenge=abc")
        .body(Body::empty())?;
    let resp = app.clone().oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    Ok(())
}

#[tokio::test]
async fn email_http_providers_error_retry_after_and_template_helpers() -> TestResult {
    let engine = EmailTemplateEngine::new();
    let tpl = "{% if ifCond(a, '==', b) %}eq{% endif %}\
               {% if ifCond(a, '!=', c) %}ne{% endif %}\
               {% if ifCond(a, '<', c) %}lt{% endif %}\
               {% if ifCond(a, '<=', b) %}le{% endif %}\
               {% if ifCond(c, '>', a) %}gt{% endif %}\
               {% if ifCond(c, '>=', c) %}ge{% endif %}";
    let (rendered, _plain) = engine.render(tpl, &json!({ "a": 1, "b": 1, "c": 2 }), None)?;
    assert_eq!(rendered, "eqneltlegtge");

    let hits = Arc::new(AtomicUsize::new(0));
    let h_clone = Arc::clone(&hits);
    let err_app = Router::new().fallback(any(move || {
        let h = Arc::clone(&h_clone);
        async move {
            let n = h.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                let mut resp = (
                    StatusCode::TOO_MANY_REQUESTS,
                    Json(json!({ "message": "rate limited", "ErrorCode": 429 })),
                )
                    .into_response();
                resp.headers_mut()
                    .insert("retry-after", HeaderValue::from_static("0"));
                resp
            } else {
                let mut resp = (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "message": "provider rejected message",
                        "ErrorCode": 406,
                        "error": { "code": "ErrorMessageSubmissionBlocked", "message": "blocked" }
                    })),
                )
                    .into_response();
                resp.headers_mut().insert(
                    "x-amzn-errortype",
                    HeaderValue::from_static("MessageRejected"),
                );
                resp
            }
        }
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, err_app).await;
    });
    let base = format!("http://{addr}");

    let mut api = HttpMailApi::new(Duration::from_secs(5));
    api.base_delay = Duration::from_millis(1);
    api.max_attempts = 2;

    let msg = base_email();

    let ses = AmazonSesTransport {
        region: "us-east-1".to_owned(),
        access_key_id: "AKIA".to_owned(),
        secret_access_key: "SECRET".to_owned(),
        session_token: Some("SESSION".to_owned()),
        base_url: Some(base.clone()),
        api: api.clone(),
    };
    assert_eq!(ses.provider_name(), "Amazon SES");
    assert!(ses.send_mail(&msg).await.is_err());

    let graph = MicrosoftGraphTransport {
        access_token: "tok".to_owned(),
        oauth: None,
        base_url: base.clone(),
        api: api.clone(),
    };
    assert_eq!(graph.provider_name(), "Microsoft Graph");
    assert!(graph.send_mail(&msg).await.is_err());

    let mg = MailgunTransport {
        domain: "mg.example.com".to_owned(),
        api_key: "key".to_owned(),
        region: ou_notifications::email::MailgunRegion::Us,
        base_url: base.clone(),
        api: api.clone(),
    };
    assert_eq!(mg.provider_name(), "Mailgun");
    assert!(mg.send_mail(&msg).await.is_err());

    let pm = PostmarkTransport {
        server_token: "tok".to_owned(),
        base_url: base.clone(),
        api: api.clone(),
    };
    assert_eq!(pm.provider_name(), "Postmark");
    assert!(pm.send_mail(&msg).await.is_err());

    let rs = ResendTransport {
        api_key: "re_123".to_owned(),
        base_url: base.clone(),
        api: api.clone(),
    };
    assert_eq!(rs.provider_name(), "Resend");
    assert!(rs.send_mail(&msg).await.is_err());

    let sg = SendGridTransport {
        api_key: "SG.123".to_owned(),
        base_url: base,
        is_project_config: false,
        api,
    };
    assert_eq!(sg.provider_name(), "SendGrid");
    assert!(sg.send_mail(&msg).await.is_err());

    let sns_bad_pem = verify_amazon_sns_event(
        &json!({
            "Type": "Notification",
            "TopicArn": "arn:aws:sns:us-east-1:123456789012:ses",
            "SigningCertURL": "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-123.pem",
            "Signature": "AAAA",
            "Message": "{}",
            "MessageId": "1",
            "Timestamp": "2026-01-01T00:00:00Z"
        }),
        &["arn:aws:sns:us-east-1:123456789012:ses".to_owned()],
        |_| Ok("-----BEGIN PUBLIC KEY-----\nAAAA\n-----END PUBLIC KEY-----".to_owned()),
    );
    assert!(!sns_bad_pem.verified);

    let sns_bad_cert = verify_amazon_sns_event(
        &json!({
            "Type": "Notification",
            "TopicArn": "arn:aws:sns:us-east-1:123456789012:ses",
            "SigningCertURL": "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-123.pem",
            "Signature": "AAAA",
            "Message": "{}",
            "MessageId": "1",
            "Timestamp": "2026-01-01T00:00:00Z"
        }),
        &["arn:aws:sns:us-east-1:123456789012:ses".to_owned()],
        |_| Ok("-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----".to_owned()),
    );
    assert!(!sns_bad_cert.verified);

    Ok(())
}

#[tokio::test]
async fn messaging_push_error_and_validation_branches() -> TestResult {
    let err_app = Router::new().fallback(any(|| async {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "description": "upstream failure" })),
        )
    }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, err_app).await;
    });
    let base = format!("http://{addr}");

    let tg = TelegramClient::new(&base);
    let _ = TelegramClient::default();
    let _ = WhatsAppClient::default();
    assert!(tg.send_message("bot-tok", "123", "hi", None).await.is_err());

    let wa = WhatsAppClient::new(&base);
    assert!(wa
        .send_template_message(
            "access-tok",
            "phone-id",
            "+1555",
            "alert_tpl",
            "en_US",
            "Hi {{name}}",
            &["name".to_owned()],
            &HashMap::from([("name".to_owned(), "Ops".to_owned())]),
        )
        .await
        .is_err());

    assert!(
        send_discord_webhook(&format!("{base}/discord"), "hi", false)
            .await
            .is_err()
    );
    assert!(send_discord_webhook("https://evil.example/wh", "hi", true)
        .await
        .is_err());

    let expo = ExpoPushClient::new(format!("{base}/send"), format!("{base}/receipts"), None);
    let target = ExpoPushTarget {
        to: "ExponentPushToken[abc]".to_owned(),
        title: "t".to_owned(),
        body: "b".to_owned(),
        url: None,
        level: PushDeliveryLevel::Standard,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    };
    assert!(expo.send_batch(&[target]).await.is_err());
    assert!(expo.poll_receipts(&["r1".to_owned()]).await.is_err());

    for raw in [
        "not-json",
        "{}",
        r#"{"endpoint":"ftp://push.example/sub","keys":{"p256dh":"a","auth":"b"}}"#,
        r#"{"endpoint":"https://user:pass@push.example/sub","keys":{"p256dh":"a","auth":"b"}}"#,
        r#"{"endpoint":"https://push.example/sub","keys":{"p256dh":"","auth":"b"}}"#,
    ] {
        assert!(parse_unified_push_subscription(raw).is_err());
    }
    let bad_auth_json = json!({
        "endpoint": "https://push.example/sub",
        "keys": {
            "p256dh": URL_SAFE_NO_PAD.encode(vec![4u8; 65]),
            "auth": URL_SAFE_NO_PAD.encode(vec![1u8; 8])
        }
    })
    .to_string();
    assert!(parse_unified_push_subscription(&bad_auth_json).is_err());

    let bad_p256 = URL_SAFE_NO_PAD.encode(vec![0u8; 10]);
    let good_p256 = URL_SAFE_NO_PAD.encode(vec![0x04u8; 65]);
    let bad_auth = URL_SAFE_NO_PAD.encode(vec![0u8; 8]);
    let good_auth = URL_SAFE_NO_PAD.encode(vec![0x01u8; 16]);
    assert!(encrypt_rfc8291_aes128gcm(b"hi", &bad_p256, &good_auth, None).is_err());
    assert!(encrypt_rfc8291_aes128gcm(b"hi", &good_p256, &bad_auth, None).is_err());

    let dev = UnifiedPushDeviceKeys::generate()?;
    assert!(dev.decrypt_rfc8291_aes128gcm(&[0u8; 10]).is_err());
    let mut bad_keyid = vec![0u8; 90];
    bad_keyid[20] = 32;
    assert!(dev.decrypt_rfc8291_aes128gcm(&bad_keyid).is_err());

    let sub = UnifiedPushSubscription {
        endpoint: format!("{base}/up"),
        p256dh: dev.p256dh.clone(),
        auth: dev.auth.clone(),
        distributor: None,
    };
    assert!(send_unified_push(&sub, b"hello", "high").await.is_err());

    assert!(send_web_push(
        "https://evil.example/sub",
        &dev.p256dh,
        &dev.auth,
        b"hi",
        "mailto:ops@example.com",
        &[],
        true,
    )
    .await
    .is_err());

    Ok(())
}

#[tokio::test]
async fn slack_teams_voice_error_and_fallback_paths() -> TestResult {
    let png_uri = format!("data:image/png;base64,{TINY_PNG_B64}");
    let parsed_img = parse_inline_image_data_uri(&png_uri).ok_or("png")?;
    let built = build_slack_blocks(
        &[SlackBlockInput::Markdown(format!(
            "Check ![graph]({png_uri}) right now"
        ))],
        &HashMap::new(),
        false,
    );
    assert!(!built.blocks.is_empty());

    let mode = Arc::new(AtomicUsize::new(0));
    let m_clone = Arc::clone(&mode);
    let slack_err_app = Router::new()
        .route(
            "/files.getUploadURLExternal",
            post(move || {
                let m = Arc::clone(&m_clone);
                async move {
                    match m.fetch_add(1, Ordering::SeqCst) {
                        0 => (StatusCode::OK, Json(json!({ "ok": true }))),
                        1 => (
                            StatusCode::OK,
                            Json(json!({ "ok": true, "upload_url": "https://files.slack.com/up" })),
                        ),
                        2 => (
                            StatusCode::OK,
                            Json(json!({ "ok": true, "upload_url": "https://evil.example/up", "file_id": "F1" })),
                        ),
                        _ => (
                            StatusCode::OK,
                            Json(json!({ "ok": false, "error": "not_authed" })),
                        ),
                    }
                }
            }),
        )
        .fallback(any(|| async {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": "server_err" })),
            )
        }));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, slack_err_app).await;
    });
    let sbase = format!("http://{addr}");

    let slack_strict = SlackClient::new(&sbase, true);
    let u1 = slack_strict
        .upload_single_image("xoxb-1", &parsed_img, "a.png")
        .await;
    assert_eq!(u1.error.as_deref(), Some("missing_upload_url"));
    let u2 = slack_strict
        .upload_single_image("xoxb-1", &parsed_img, "a.png")
        .await;
    assert_eq!(u2.error.as_deref(), Some("missing_file_id"));
    let u3 = slack_strict
        .upload_single_image("xoxb-1", &parsed_img, "a.png")
        .await;
    assert_eq!(u3.error.as_deref(), Some("untrusted_upload_url"));
    let u4 = slack_strict
        .upload_single_image("xoxb-1", &parsed_img, "a.png")
        .await;
    assert!(u4.error.is_some());
    let slack_open = SlackClient::new(&sbase, false);
    assert!(slack_open
        .send_incoming_webhook(&format!("{sbase}/wh"), "hi", None)
        .await
        .is_err());
    assert!(slack_open
        .chat_delete("xoxb-1", "C1", "123.45")
        .await
        .is_err());
    assert!(slack_open
        .chat_update("xoxb-1", "C1", "123.45", "hi", &[])
        .await
        .is_err());

    let xml_no_caller = build_twiml_for_call(
        &[TwimlStep::Dial {
            phone_number: "+15551234567".to_owned(),
            caller_id: None,
        }],
        "en-US",
        None,
    );
    assert!(xml_no_caller.contains("<Dial><Number>+15551234567</Number></Dial>"));

    let card = build_adaptive_card_v15(
        "Title",
        &format!("Alert body ![diagram]({png_uri})"),
        &[TeamsCardButton {
            title: "Acknowledge".to_owned(),
            url: None,
            data: Some(json!({ "action": "ack" })),
        }],
        20_000,
        false,
    );
    assert!(card.to_string().contains("Action.Submit"));

    assert!(MicrosoftTeamsCloud::parse(Some("invalid-cloud")).is_err());
    assert!(!MicrosoftTeamsServiceUrl::is_trusted(
        "http://smba.trafficmanager.net/amer/"
    ));

    let pdk = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let pkcs8 = pdk.as_der()?;
    let kp = RsaKeyPair::from_pkcs8(pkcs8.as_ref())?;
    let spki = pdk.public_key().as_der()?;
    fn read_tlv(data: &[u8]) -> Option<(u8, &[u8], &[u8])> {
        let tag = *data.first()?;
        let b = *data.get(1)?;
        let (len, hdr) = if b < 0x80 {
            (b as usize, 2)
        } else {
            let n = (b & 0x7F) as usize;
            let mut l = 0usize;
            for &x in data.get(2..2 + n)? {
                l = (l << 8) | (x as usize);
            }
            (l, 2 + n)
        };
        Some((tag, data.get(hdr..hdr + len)?, data.get(hdr + len..)?))
    }
    let (_, seq, _) = read_tlv(spki.as_ref()).ok_or("seq")?;
    let (_, _, rest) = read_tlv(seq).ok_or("alg")?;
    let (_, bits, _) = read_tlv(rest).ok_or("bits")?;
    let (_, rsa_seq, _) = read_tlv(&bits[1..]).ok_or("rsa")?;
    let (_, n_raw, r2) = read_tlv(rsa_seq).ok_or("n")?;
    let (_, e_raw, _) = read_tlv(r2).ok_or("e")?;
    let n_b64 = URL_SAFE_NO_PAD.encode(n_raw.strip_prefix(&[0]).unwrap_or(n_raw));
    let e_b64 = URL_SAFE_NO_PAD.encode(e_raw.strip_prefix(&[0]).unwrap_or(e_raw));

    let t_listener = TcpListener::bind("127.0.0.1:0").await?;
    let t_addr = t_listener.local_addr()?;
    let tbase = format!("http://{t_addr}");
    let tbase_open = tbase.clone();
    let jwks_app = Router::new()
        .route(
            "/openid-no-jwks",
            get(|| async { Json(json!({ "issuer": "https://api.botframework.com" })) }),
        )
        .route(
            "/openid-ok",
            get(move || {
                let u = format!("{tbase_open}/jwks");
                async move { Json(json!({ "jwks_uri": u })) }
            }),
        )
        .route(
            "/jwks",
            get(move || {
                let n = n_b64.clone();
                let e = e_b64.clone();
                async move {
                    Json(json!({
                        "keys": [{ "kid": "k1", "kty": "RSA", "n": n, "e": e }]
                    }))
                }
            }),
        )
        .fallback(any(|| async {
            (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(json!({ "error": { "code": "MessageSizeTooBig", "message": "too large" } })),
            )
        }));
    tokio::spawn(async move {
        let _ = axum::serve(t_listener, jwks_app).await;
    });

    let now = Utc::now().timestamp();
    let bad_verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        "app-1",
        Some(format!("{tbase}/openid-no-jwks")),
    );
    assert!(bad_verifier
        .verify_request("Bearer a.b.c", "msteams", now)
        .await
        .is_err());

    let verifier = BotFrameworkTokenVerifier::new(
        MicrosoftTeamsCloud::Commercial,
        "app-1",
        Some(format!("{tbase}/openid-ok")),
    );
    assert!(verifier
        .verify_request("Bearer malformed", "msteams", now)
        .await
        .is_err());

    let sign = |claims: Value| -> Result<String, Box<dyn std::error::Error>> {
        let h = URL_SAFE_NO_PAD.encode(json!({"alg":"RS256","kid":"k1"}).to_string().as_bytes());
        let p = URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes());
        let si = format!("{h}.{p}");
        let mut sig = vec![0u8; kp.public_modulus_len()];
        kp.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            si.as_bytes(),
            &mut sig,
        )?;
        Ok(format!("{si}.{}", URL_SAFE_NO_PAD.encode(&sig)))
    };
    let tok_iss = sign(
        json!({ "iss": "https://wrong.iss", "aud": "app-1", "exp": now + 300, "nbf": now - 10 }),
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {tok_iss}"), "msteams", now)
        .await
        .is_err());
    let tok_aud = sign(
        json!({ "iss": "https://api.botframework.com", "aud": "wrong-app", "exp": now + 300, "nbf": now - 10 }),
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {tok_aud}"), "msteams", now)
        .await
        .is_err());
    let tok_nbf = sign(
        json!({ "iss": "https://api.botframework.com", "aud": "app-1", "exp": now + 300, "nbf": now + 3600 }),
    )?;
    assert!(verifier
        .verify_request(&format!("Bearer {tok_nbf}"), "msteams", now)
        .await
        .is_err());

    let tc = MicrosoftTeamsClient::new(MicrosoftTeamsCloud::Commercial, false);
    assert!(tc
        .send_incoming_webhook(&format!("{tbase}/wh"), "Title", "hi")
        .await
        .is_err());

    for lang in ["pt", "ja", "zh", "fr", "de", "es"] {
        let xml = build_twiml_for_call(
            &[
                TwimlStep::Say {
                    message: "Hello".to_owned(),
                },
                TwimlStep::Dial {
                    phone_number: "+15551234567".to_owned(),
                    caller_id: Some("+15550001111".to_owned()),
                },
                TwimlStep::Hangup,
            ],
            lang,
            None,
        );
        assert!(xml.contains("<Dial"));
    }

    let tw_err = TwilioClient::new("AC1", "tok", "+15550001111", Some(sbase.clone()));
    assert!(tw_err.send_sms("+1555", "hi", None).await.is_err());
    assert!(tw_err
        .make_call(
            "+1555",
            &[TwimlStep::Hangup],
            "en-US",
            None,
            None,
            Some("https://cb.example/amd"),
        )
        .await
        .is_err());
    assert!(tw_err.search_available_numbers("US", None).await.is_err());
    assert!(tw_err.purchase_number("+15550001111", None).await.is_err());
    assert!(tw_err.release_number("PN_ERR").await.is_err());

    let mut gw_empty = CallAndSmsGatewayClient::new("", "sec");
    gw_empty.retry_delays = [Duration::from_millis(1), Duration::from_millis(1)];
    assert!(
        !gw_empty
            .send(CallAndSmsGatewayEvent::Sms, &json!({}))
            .await
            .delivered
    );

    let disp = AlternativeTelephonyDispatcher::default();
    assert!(disp
        .dispatch(
            &AlternativeProviderConfig {
                kind: TelephonyProviderKind::Telnyx,
                base_url: sbase,
                api_key: "k".to_owned(),
                api_secret: None,
                from: "+1555".to_owned(),
                region_or_plan: None,
                body_template: None,
            },
            "+15552223333",
            "hi",
            false,
        )
        .await
        .is_err());

    Ok(())
}

#[test]
fn rules_validation_cover_pages_and_all_conditions() -> TestResult {
    let store = OnCallRuleClaimStore::new(None);
    assert!(format!("{store:?}").contains("OnCallRuleClaimStore"));
    assert!(store.claims_map("missing").is_empty());

    assert!(validate_repeat_for_channel(7, NotificationChannel::Email).is_err());
    assert!(validate_repeat_for_channel(10, NotificationChannel::Slack).is_err());

    for bad in [
        json!({ "_type": "RestrictionTimes", "value": {} }),
        json!({ "_type": "RestrictionTimes", "value": { "restictionType": "Bogus" } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Bogus" } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Daily" } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Daily", "dayRestrictionTimes": { "startTime": "2026-01-01T09:00:00Z", "endTime": "2026-01-01T09:00:00Z" } } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [] } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": ["not-obj"] } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [{ "startDay": "Nope", "endDay": "Monday", "startTime": "2026-01-01T09:00:00Z", "endTime": "2026-01-01T17:00:00Z" }] } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [{ "startDay": "Monday", "endDay": "Nope", "startTime": "2026-01-01T09:00:00Z", "endTime": "2026-01-01T17:00:00Z" }] } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [{ "startDay": "Monday", "endDay": "Monday", "startTime": "2026-01-01T09:00:00Z", "endTime": "2026-01-01T09:00:00Z" }] } }),
        json!({ "_type": "RestrictionTimes", "value": { "restrictionType": "Weekly", "weeklyRestrictionTimes": [{ "startDay": "Monday", "endDay": "Friday", "startTime": { "_type": "DateTime", "value": "not-a-date" }, "endTime": "2026-01-01T17:00:00Z" }] } }),
    ] {
        assert!(RestrictionTimes::from_written_json(&bad, None).is_err());
    }

    let valid_weekly = json!({
        "_type": "RestrictionTimes",
        "value": {
            "restrictionType": "Weekly",
            "weeklyRestrictionTimes": [{
                "startDay": "Monday",
                "endDay": "Friday",
                "startTime": { "_type": "DateTime", "value": "2026-01-01T09:00:00Z" },
                "endTime": { "_type": "DateTime", "value": "2026-01-01T17:00:00Z" }
            }]
        }
    });
    let rt = RestrictionTimes::from_written_json(&valid_weekly, None)?;
    assert!(rt.to_api_json().to_string().contains("Weekly"));
    assert!(rt.to_database_json().to_string().contains("Weekly"));

    let now = Utc::now();
    let incoming_run = OnCallRunDescriptor {
        execution_log_id: "exec-in".to_owned(),
        policy_id: Some("pol-1".to_owned()),
        policy_name: Some("Primary".to_owned()),
        page_again_number: 0,
        triggered_by_user_id: None,
        triggered_by_user_name: None,
        triggered_by_workflow_id: None,
        triggered_by_workflow_name: None,
        is_observer_page: false,
        event_type: UserNotificationEventType::IncidentCreated,
    };
    let wf_page = UserOnCallPageRecord {
        user_on_call_log_id: "l-wf".to_owned(),
        user_id: "u1".to_owned(),
        record_key: "inc:1".to_owned(),
        status: UserOnCallPageStatus::Executing,
        run_status: PolicyRunStatus::Executing,
        created_at: now - ChronoDuration::minutes(5),
        acknowledged_at: None,
        run: OnCallRunDescriptor {
            execution_log_id: "exec-wf".to_owned(),
            policy_id: None,
            policy_name: None,
            page_again_number: 0,
            triggered_by_user_id: None,
            triggered_by_user_name: None,
            triggered_by_workflow_id: Some("wf-1".to_owned()),
            triggered_by_workflow_name: Some("AutoEscalate".to_owned()),
            is_observer_page: false,
            event_type: UserNotificationEventType::IncidentCreated,
        },
        executed_claims: HashMap::new(),
    };
    let person_page = UserOnCallPageRecord {
        user_on_call_log_id: "l-p".to_owned(),
        acknowledged_at: Some(now),
        status: UserOnCallPageStatus::Acknowledged,
        run: OnCallRunDescriptor {
            execution_log_id: "exec-p".to_owned(),
            policy_id: None,
            policy_name: None,
            page_again_number: 0,
            triggered_by_user_id: Some("u2".to_owned()),
            triggered_by_user_name: Some("Alice".to_owned()),
            triggered_by_workflow_id: None,
            triggered_by_workflow_name: None,
            is_observer_page: false,
            event_type: UserNotificationEventType::IncidentCreated,
        },
        ..wf_page.clone()
    };
    assert_eq!(
        get_on_call_page_cover_name(&wf_page.run).kind,
        OnCallPageCoverKind::WorkflowPage
    );
    assert_eq!(
        get_on_call_page_cover_name(&person_page.run).kind,
        OnCallPageCoverKind::PersonPage
    );
    let person_page_open = UserOnCallPageRecord {
        status: UserOnCallPageStatus::Executing,
        acknowledged_at: None,
        ..person_page.clone()
    };
    assert!(
        find_cover_page(&incoming_run, "u1", "inc:1", std::slice::from_ref(&wf_page)).is_some()
    );
    assert!(find_cover_page(
        &incoming_run,
        "u1",
        "inc:1",
        std::slice::from_ref(&person_page_open)
    )
    .is_some());
    assert_eq!(
        evaluate_merged_page_standing(None, false).standing,
        OnCallMergedPageStanding::TakesOver
    );
    assert_eq!(
        evaluate_merged_page_standing(Some(&person_page), false).standing,
        OnCallMergedPageStanding::Answered
    );

    assert!(does_condition_match(
        &["50".to_owned()],
        ConditionType::LessThan,
        &["100".to_owned()]
    ));
    assert!(does_condition_match(
        &["50".to_owned()],
        ConditionType::GreaterThanOrEqualTo,
        &["50".to_owned()]
    ));
    assert!(does_condition_match(
        &["50".to_owned()],
        ConditionType::LessThanOrEqualTo,
        &["50".to_owned()]
    ));
    assert!(does_condition_match(
        &[],
        ConditionType::NotContains,
        &["x".to_owned()]
    ));

    let ctx = WorkspaceEventContext {
        project_id: "p1".to_owned(),
        resource_type: WorkspaceResourceType::Incident,
        resource_id: "i1".to_owned(),
        event_kind: WorkspaceEventKind::Created,
        occurred_at: now,
        title: "50".to_owned(),
        description: "desc".to_owned(),
        severity_id: Some("sev-1".to_owned()),
        state_id: Some("st-1".to_owned()),
        label_ids: vec!["lbl-1".to_owned()],
        monitor_ids: vec!["mon-1".to_owned()],
        on_call_policy_ids: vec!["oc-1".to_owned()],
        is_private: false,
        existing_threads: HashMap::new(),
    };
    let rule = WorkspaceNotificationRule {
        id: "r1".to_owned(),
        project_id: "p1".to_owned(),
        platform: WorkspacePlatform::Slack,
        resource_type: WorkspaceResourceType::Incident,
        enabled_events: vec![WorkspaceEventKind::Created],
        match_mode: FilterMatchMode::All,
        conditions: vec![
            RuleCondition {
                field: ConditionField::MonitorIds,
                condition: ConditionType::ContainsAny,
                values: vec!["mon-1".to_owned()],
            },
            RuleCondition {
                field: ConditionField::OnCallPolicyIds,
                condition: ConditionType::ContainsAny,
                values: vec!["oc-1".to_owned()],
            },
            RuleCondition {
                field: ConditionField::Title,
                condition: ConditionType::LessThan,
                values: vec!["100".to_owned()],
            },
        ],
        target_channel_ids: vec!["C1".to_owned()],
        create_new_channel: false,
        new_channel_prefix: None,
        post_updates_in_thread: true,
        restriction_times: None,
    };
    assert!(WorkspaceNotificationRuleEngine::matches_rule(&rule, &ctx)?);

    Ok(())
}
