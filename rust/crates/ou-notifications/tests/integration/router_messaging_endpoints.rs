//! What Telegram and Meta send the notification router, and the master admin's test sends, with the
//! providers faked on 127.0.0.1.
use crate::router_support::{
    counted_fields, keyed_router, post_json_with_headers, router, send, FakeProvider, OwnLedger,
    RecordingMailTransport, Reply, TestAuthFixture, TestResult,
};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use ou_http_kit::sign_oneuptime_webhook;
use ou_notifications::messaging_push::WhatsAppDeliveryStatus;
use ou_notifications::router::NotificationRouterState;
use ou_notifications::voice_sms::TwilioClient;
use ou_notifications::whatsapp_store::InMemoryWhatsAppStatusStore;
use serde_json::{json, Value};
use std::sync::Arc;

// ----------------------------------------------------------------------------
// Telegram
// ----------------------------------------------------------------------------

/// A webhook secret as Node mints one: 32 to 100 characters of `[A-Za-z0-9_-]`.
const TELEGRAM_SECRET: &str = "tg_secret_0123456789abcdefghijklmnopqrstuvwxyz";

async fn telegram_update(
    configured_secret: Option<&str>,
    presented_secret: Option<&str>,
    body: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        telegram_webhook_secret: configured_secret.map(str::to_owned),
        ..NotificationRouterState::default()
    });
    let mut request = Request::builder()
        .method("POST")
        .uri("/api/notification/telegram/webhook")
        .header("content-type", "application/json");
    if let Some(secret) = presented_secret {
        request = request.header("x-telegram-bot-api-secret-token", secret);
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

#[tokio::test]
async fn telegram_webhook_takes_an_update_carrying_the_configured_secret() -> TestResult {
    let reply = telegram_update(
        Some(TELEGRAM_SECRET),
        Some(TELEGRAM_SECRET),
        r#"{"update_id":42,"message":{"text":"/start"}}"#,
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "update_id": 42 }));
    Ok(())
}

#[tokio::test]
async fn telegram_webhook_refuses_an_update_without_the_secret_before_reading_it() -> TestResult {
    for presented in [None, Some("tg_secret_wrong"), Some("")] {
        let reply = telegram_update(Some(TELEGRAM_SECRET), presented, "not json").await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{presented:?}");
        assert_eq!(reply.error()?, "invalid telegram secret token");
    }
    Ok(())
}

#[tokio::test]
async fn telegram_webhook_is_disabled_while_no_strong_secret_is_configured() -> TestResult {
    // Neither an unset secret nor a weak one turns authentication off.
    for configured in [None, Some("tg-sec"), Some("   ")] {
        let reply = telegram_update(configured, configured, r#"{"update_id":1}"#).await?;
        assert_eq!(
            reply.status,
            StatusCode::SERVICE_UNAVAILABLE,
            "{configured:?}"
        );
        assert_eq!(reply.error()?, "telegram webhook secret not configured");
    }
    Ok(())
}

#[tokio::test]
async fn telegram_webhook_refuses_an_authenticated_body_that_is_not_json() -> TestResult {
    let reply = telegram_update(Some(TELEGRAM_SECRET), Some(TELEGRAM_SECRET), "update=1").await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "invalid json");
    Ok(())
}

// ----------------------------------------------------------------------------
// WhatsApp
// ----------------------------------------------------------------------------

const WHATSAPP_APP_SECRET: &str = "meta-app-secret";

async fn whatsapp_verify(
    configured: Option<&str>,
    query: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        whatsapp_verify_token: configured.map(str::to_owned),
        ..NotificationRouterState::default()
    });
    let request = Request::builder()
        .method("GET")
        .uri(format!("/whatsapp/webhook?{query}"))
        .body(Body::empty())?;
    send(&app, request).await
}

#[tokio::test]
async fn whatsapp_verification_echoes_the_challenge_for_the_configured_token() -> TestResult {
    let reply = whatsapp_verify(
        Some("verify-me"),
        "hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=1158201444",
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.text(), "1158201444");
    Ok(())
}

#[tokio::test]
async fn whatsapp_verification_with_a_wrong_or_unconfigured_token_is_403() -> TestResult {
    let cases = [
        (
            Some("verify-me"),
            "hub.mode=subscribe&hub.verify_token=guess&hub.challenge=1",
        ),
        (Some("verify-me"), "hub.mode=subscribe&hub.challenge=1"),
        (None, "hub.mode=subscribe&hub.verify_token=&hub.challenge=1"),
        (
            Some("  "),
            "hub.mode=subscribe&hub.verify_token=%20&hub.challenge=1",
        ),
    ];
    for (configured, query) in cases {
        let reply = whatsapp_verify(configured, query).await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{query}");
        assert_eq!(reply.error()?, "whatsapp verification failed");
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_verification_that_is_not_a_subscribe_challenge_is_400() -> TestResult {
    for query in [
        "hub.mode=unsubscribe&hub.verify_token=verify-me&hub.challenge=1",
        "hub.mode=subscribe&hub.verify_token=verify-me",
        "hub.mode=subscribe&hub.verify_token=verify-me&hub.challenge=",
    ] {
        let reply = whatsapp_verify(Some("verify-me"), query).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{query}");
        assert_eq!(
            reply.error()?,
            "not a whatsapp webhook verification request"
        );
    }
    Ok(())
}

/// A Meta webhook event carrying `statuses` where Meta puts them.
fn meta_status_event(statuses: Value) -> String {
    json!({
        "object": "whatsapp_business_account",
        "entry": [{
            "id": "WABA-1",
            "changes": [
                { "field": "messages", "value": { "messaging_product": "whatsapp", "statuses": statuses } },
                { "field": "message_template_status_update", "value": { "event": "APPROVED" } }
            ]
        }]
    })
    .to_string()
}

async fn post_whatsapp_event(
    state: &Arc<NotificationRouterState>,
    body: &str,
    signature: Option<String>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = keyed_router(Arc::clone(state));
    let mut request = Request::builder()
        .method("POST")
        .uri("/whatsapp/webhook")
        .header("content-type", "application/json");
    if let Some(signature) = signature {
        request = request.header("x-hub-signature-256", signature);
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

fn signed(body: &str) -> Option<String> {
    Some(sign_oneuptime_webhook(WHATSAPP_APP_SECRET, body.as_bytes()))
}

/// A server whose logs name the messages in `known`.
fn whatsapp_state(known: &[(&str, WhatsAppDeliveryStatus)]) -> Arc<NotificationRouterState> {
    let known = known.iter().copied();
    whatsapp_logs(Arc::new(InMemoryWhatsAppStatusStore::with_statuses(known)))
}

/// A server with a message on its way to Meta, which did not say yet what it calls it.
fn whatsapp_sending() -> Arc<NotificationRouterState> {
    let logs = Arc::new(InMemoryWhatsAppStatusStore::new());
    logs.send_one();
    whatsapp_logs(logs)
}

fn whatsapp_logs(logs: Arc<InMemoryWhatsAppStatusStore>) -> Arc<NotificationRouterState> {
    let state = NotificationRouterState {
        whatsapp_app_secret: Some(WHATSAPP_APP_SECRET.to_owned()),
        whatsapp_statuses: logs,
        ..NotificationRouterState::default()
    };
    Arc::new(state)
}

#[tokio::test]
async fn whatsapp_event_advances_known_messages_and_never_downgrades_them() -> TestResult {
    use WhatsAppDeliveryStatus::{Delivered, Read, Sent};
    let state = whatsapp_state(&[("wamid.a", Sent), ("wamid.b", Read), ("wamid.c", Delivered)]);
    let body = meta_status_event(json!([
        { "id": "wamid.a", "status": "delivered", "timestamp": "1765500000" },
        { "id": "wamid.b", "status": "delivered", "timestamp": "1765500000" },
        { "id": "wamid.c", "status": "read", "timestamp": "1765500000" },
        { "id": "wamid.a", "status": "deleted" },
        { "status": "read" }
    ]));

    let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "updated": 2 }));
    assert_eq!(
        state.whatsapp_statuses.get_status("wamid.a").await?,
        Some(Delivered)
    );
    assert_eq!(
        state.whatsapp_statuses.get_status("wamid.b").await?,
        Some(Read)
    );
    assert_eq!(
        state.whatsapp_statuses.get_status("wamid.c").await?,
        Some(Read)
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_of_another_object_or_shape_changes_nothing() -> TestResult {
    let state = whatsapp_state(&[("wamid.a", WhatsAppDeliveryStatus::Sent)]);
    let page_event = json!({
        "object": "page",
        "entry": [{ "changes": [{ "value": { "statuses": [{ "id": "wamid.a", "status": "read" }] } }] }]
    })
    .to_string();
    let top_level_statuses =
        json!({ "statuses": [{ "id": "wamid.a", "status": "read" }] }).to_string();

    for body in [page_event, top_level_statuses] {
        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, json!({ "ok": true, "updated": 0 }));
    }
    assert_eq!(
        state.whatsapp_statuses.get_status("wamid.a").await?,
        Some(WhatsAppDeliveryStatus::Sent)
    );
    Ok(())
}

/// A status event for `statuses`, each `(id, status)` dated now.
fn statuses_now(statuses: &[(&str, &str)]) -> String {
    let now = Utc::now().timestamp().to_string();
    meta_status_event(Value::Array(
        statuses
            .iter()
            .map(|(id, status)| json!({ "id": id, "status": status, "timestamp": now }))
            .collect(),
    ))
}

#[tokio::test]
async fn whatsapp_event_asks_meta_again_for_a_status_that_comes_while_its_send_is_on_its_way(
) -> TestResult {
    use WhatsAppDeliveryStatus::{Delivered, Sent};
    let logs = Arc::new(InMemoryWhatsAppStatusStore::with_statuses([(
        "wamid.known",
        Sent,
    )]));
    logs.send_one();
    let state = whatsapp_logs(Arc::clone(&logs));

    // Meta reports the message's status before it answers the send with its id.
    let early = statuses_now(&[("wamid.late", "sent"), ("wamid.known", "delivered")]);
    let reply = post_whatsapp_event(&state, &early, signed(&early)).await?;
    assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(reply.json()?, json!({ "retry": true, "updated": 1 }));
    // The status Meta will send again changes nothing yet; the known one is applied now.
    assert_eq!(logs.get("wamid.known"), Some(Delivered));
    assert_eq!(logs.get("wamid.late"), None);

    // Sent again, the status finds the message's id.
    logs.insert("wamid.late", Sent);
    let again = statuses_now(&[("wamid.late", "delivered")]);
    let reply = post_whatsapp_event(&state, &again, signed(&again)).await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "updated": 1 }));
    assert_eq!(logs.get("wamid.late"), Some(Delivered));
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_answers_200_for_a_recent_unknown_status_while_nothing_is_on_its_way(
) -> TestResult {
    // Every status up to 10 minutes old was asked for again, sends or none: with two
    // replicas, Meta sent each status the other one's message got for 10 minutes.
    let state = whatsapp_state(&[("wamid.known", WhatsAppDeliveryStatus::Sent)]);
    let body = statuses_now(&[("wamid.not-ours", "sent"), ("wamid.known", "delivered")]);

    let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({ "ok": true, "updated": 1 }));
    assert_eq!(
        state.whatsapp_statuses.get_status("wamid.known").await?,
        Some(WhatsAppDeliveryStatus::Delivered)
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_reads_a_status_time_as_nodes_number_does() -> TestResult {
    let now = Utc::now().timestamp();
    // Meta sends a string of Unix seconds; Number() reads more than that.
    let recent = [
        json!(now.to_string()),
        json!(format!(" {now}.5\n")),
        json!(now - 30),
        json!(format!("{now}e0")),
        json!([now.to_string()]),
        // Ten minutes ago, less ten seconds: ahead of the clock is recent too.
        json!((now - 590).to_string()),
        json!((now + 60).to_string()),
    ];
    for timestamp in recent {
        let state = whatsapp_sending();
        let body = meta_status_event(json!([
            { "id": "wamid.not-yet-logged", "status": "sent", "timestamp": timestamp }
        ]));

        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

        assert_eq!(reply.status, StatusCode::SERVICE_UNAVAILABLE, "{timestamp}");
        assert_eq!(reply.json()?, json!({ "retry": true, "updated": 0 }));
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_does_not_ask_again_for_an_old_or_undated_unknown_status() -> TestResult {
    let now = Utc::now().timestamp();
    let not_recent = [
        // Ten minutes ago, and ten seconds more.
        Some(json!((now - 610).to_string())),
        Some(json!(now - 3600)),
        Some(json!("soon")),
        Some(json!("Infinity")),
        Some(json!("  ")),
        Some(json!(1.5)),
        Some(json!(true)),
        Some(json!(null)),
        Some(json!({ "seconds": now })),
        Some(json!([now, now])),
        None,
    ];
    for timestamp in not_recent {
        // A send on its way, so what decides is the status's time alone.
        let state = whatsapp_sending();
        let mut status = json!({ "id": "wamid.never-logged", "status": "delivered" });
        if let Some(ts) = &timestamp {
            status["timestamp"] = ts.clone();
        }
        let body = meta_status_event(json!([status]));

        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

        assert_eq!(reply.status, StatusCode::OK, "{timestamp:?}");
        assert_eq!(reply.json()?, json!({ "ok": true, "updated": 0 }));
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_without_a_valid_signature_is_refused() -> TestResult {
    let state = whatsapp_state(&[("wamid.a", WhatsAppDeliveryStatus::Sent)]);
    let body = meta_status_event(json!([{ "id": "wamid.a", "status": "read" }]));
    let forged = Some(sign_oneuptime_webhook(
        "not-the-app-secret",
        body.as_bytes(),
    ));

    for signature in [None, forged, Some("sha256=zz".to_owned())] {
        let reply = post_whatsapp_event(&state, &body, signature).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.error()?, "invalid whatsapp signature");
    }
    assert_eq!(
        state.whatsapp_statuses.get_status("wamid.a").await?,
        Some(WhatsAppDeliveryStatus::Sent)
    );
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_is_refused_while_no_app_secret_is_configured() -> TestResult {
    for configured in [None, Some("  ")] {
        let state = Arc::new(NotificationRouterState {
            whatsapp_app_secret: configured.map(str::to_owned),
            ..NotificationRouterState::default()
        });
        let body = meta_status_event(json!([{ "id": "wamid.a", "status": "read" }]));

        let reply = post_whatsapp_event(&state, &body, signed(&body)).await?;

        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{configured:?}");
        assert_eq!(reply.error()?, "whatsapp app secret not configured");
    }
    Ok(())
}

#[tokio::test]
async fn whatsapp_event_that_is_signed_but_not_json_is_400() -> TestResult {
    let state = whatsapp_state(&[]);

    let reply = post_whatsapp_event(&state, "entry=1", signed("entry=1")).await?;

    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, "invalid json");
    Ok(())
}

// ----------------------------------------------------------------------------
// Server test sends (master admin only, Node ServerTestSendAnswer)
// ----------------------------------------------------------------------------

#[tokio::test]
async fn server_test_email_accepts_master_admin_and_answers_server_test_shape() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(
        NotificationRouterState {
            mail_transport: Some(Arc::clone(&transport) as _),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);

    let reply = post_json_with_headers(
        &app,
        "/server-test/email",
        &[("authorization", &ma_bearer)],
        &json!({ "toEmail": "admin@example.com" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let body = reply.json()?;
    assert_eq!(body["channel"], "email");
    assert_eq!(body["result"], "accepted");
    assert_eq!(body["to"], "admin@example.com");
    assert_eq!(body["sentThrough"], "Recording");
    assert_eq!(body["message"], Value::Null);
    let sent = transport.sent();
    let email = sent.first().ok_or("no test email was sent")?;
    assert_eq!(email.to, "admin@example.com");
    assert_eq!(email.subject, "Test Email from OneUptime");
    Ok(())
}

#[tokio::test]
async fn server_test_email_reports_refused_in_200_answer_on_transport_failure() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let transport = Arc::new(RecordingMailTransport::failing_for(&["admin@example.com"]));
    let app = router(
        NotificationRouterState {
            mail_transport: Some(Arc::clone(&transport) as _),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);

    let reply = post_json_with_headers(
        &app,
        "/server-test/email",
        &[("authorization", &ma_bearer)],
        &json!({ "toEmail": "admin@example.com" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let body = reply.json()?;
    assert_eq!(body["channel"], "email");
    assert_eq!(body["result"], "refused");
    assert!(body["message"].as_str().is_some_and(|m| !m.is_empty()));
    Ok(())
}

#[tokio::test]
async fn server_test_sms_is_sent_with_the_default_message() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let twilio = FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM9"}"#).await?;
    let app = router(
        NotificationRouterState {
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC1",
                "tok",
                "+15550001111",
                Some(twilio.base_url.clone()),
            ))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);

    let reply = post_json_with_headers(
        &app,
        "/server-test/sms",
        &[("authorization", &ma_bearer)],
        &json!({ "toPhone": "+15557654321" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({
            "channel": "sms",
            "result": "accepted",
            "to": "+15557654321",
            "sentThrough": "Twilio",
            "message": null
        })
    );
    assert!(twilio
        .single_request()?
        .form_value("Body")
        .as_deref()
        .is_some_and(|b| b.contains("test SMS from your OneUptime server")));
    Ok(())
}

#[tokio::test]
async fn server_test_sms_reports_refused_in_200_answer_when_twilio_refuses() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let twilio = FakeProvider::start(StatusCode::BAD_REQUEST, r#"{"code":21211}"#).await?;
    let app = router(
        NotificationRouterState {
            twilio_client: Some(Arc::new(TwilioClient::new(
                "AC1",
                "tok",
                "+15550001111",
                Some(twilio.base_url.clone()),
            ))),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);

    let reply = post_json_with_headers(
        &app,
        "/server-test/sms",
        &[("authorization", &ma_bearer)],
        &json!({ "toPhone": "+14155550100" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    let body = reply.json()?;
    assert_eq!(body["channel"], "sms");
    assert_eq!(body["result"], "refused");
    Ok(())
}

#[tokio::test]
async fn server_test_send_reports_not_set_up_and_rejects_unknown_channel() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let app = router(
        NotificationRouterState::default().with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);

    let email_reply = post_json_with_headers(
        &app,
        "/server-test/email",
        &[("authorization", &ma_bearer)],
        &json!({ "toEmail": "admin@example.com" }),
    )
    .await?;
    assert_eq!(email_reply.status, StatusCode::OK);
    assert_eq!(email_reply.json()?["result"], "not-set-up");

    let sms_reply = post_json_with_headers(
        &app,
        "/server-test/sms",
        &[("authorization", &ma_bearer)],
        &json!({ "toPhone": "+14155550100" }),
    )
    .await?;
    assert_eq!(sms_reply.status, StatusCode::OK);
    assert_eq!(sms_reply.json()?["result"], "not-set-up");

    let unknown_reply = post_json_with_headers(
        &app,
        "/server-test/send",
        &[("authorization", &ma_bearer)],
        &json!({ "channel": "pigeon", "to": "x" }),
    )
    .await?;
    assert_eq!(unknown_reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(unknown_reply.error()?, "unsupported test send channel");
    Ok(())
}

/// The master admin's test SMS is counted for OneUptime Health > Delivery as Node's
/// `ServerTestSendService` counted it (#14868), through the senders a real SMS goes through:
/// on the server's own settings, sent, or failed with Twilio's code. One that is not set up is
/// answered before anything is sent, and is not counted.
#[tokio::test]
async fn the_server_s_test_sms_is_counted_on_its_own_settings() -> TestResult {
    let Some(ledger) = OwnLedger::install().await? else {
        return Ok(());
    };
    let auth = TestAuthFixture::build()?;
    let ma_bearer = format!("Bearer {}", auth.master_admin_token);
    let taking = FakeProvider::start(StatusCode::CREATED, r#"{"sid":"SM9"}"#).await?;
    let refusing = FakeProvider::start(StatusCode::BAD_REQUEST, r#"{"code":21211}"#).await?;
    for (twilio, result) in [
        (Some(&taking), "accepted"),
        (Some(&refusing), "refused"),
        (None, "not-set-up"),
    ] {
        let twilio_client = twilio.map(|twilio| {
            Arc::new(TwilioClient::new(
                "AC1",
                "tok",
                "+15550001111",
                Some(twilio.base_url.clone()),
            ))
        });
        let app = router(
            NotificationRouterState {
                twilio_client,
                ..NotificationRouterState::default()
            }
            .with_auth_resolver(Arc::clone(&auth.resolver) as _),
        );
        let reply = post_json_with_headers(
            &app,
            "/server-test/sms",
            &[("authorization", &ma_bearer)],
            &json!({ "toPhone": "+14155550100" }),
        )
        .await?;
        assert_eq!(reply.json()?["result"], result);
    }

    let read = ledger.counted(2).await?;
    assert_eq!(
        counted_fields(&read),
        vec![
            ("sms|server|0|failed|twilio:21211".to_string(), 1),
            ("sms|server|0|sent|".to_string(), 1),
        ]
    );
    Ok(())
}
