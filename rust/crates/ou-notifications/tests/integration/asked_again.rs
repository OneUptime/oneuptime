//! Every way a page goes out on that was asked only once when its provider was busy, failed itself
//! or could not be reached, each against a local fake of the provider. (The other calling and SMS
//! providers: `provider_answers.rs`.)
use crate::support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::another_try::{AnotherTry, NotSent};
use ou_notifications::{
    build_expo_message_json, send_unified_push, send_web_push, ExpoPlatform, ExpoPushClient,
    ExpoPushTarget, ExpoPushTicket, MessagingError, PushDeliveryLevel, PushEndpointOutcome,
    TelegramClient, TelephonyError, TwilioClient, TwimlStep, UnifiedPushDeviceKeys,
    UnifiedPushSubscription, WhatsAppClient,
};
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use tokio::task::JoinSet;

/// How a page goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// To the app, through OneUptime's push relay.
    PushRelay,
    /// To the app, with the server's own Expo token.
    OwnExpoToken,
    /// What the relay itself asks of Expo.
    RelayToExpo,
    BrowserPush,
    UnifiedPush,
    WhatsApp,
    Telegram,
    TwilioSms,
    TwilioCall,
}

use Way::{
    BrowserPush, OwnExpoToken, PushRelay, RelayToExpo, Telegram, TwilioCall, TwilioSms,
    UnifiedPush, WhatsApp,
};

const WAYS: [Way; 9] = [
    PushRelay,
    OwnExpoToken,
    RelayToExpo,
    BrowserPush,
    UnifiedPush,
    WhatsApp,
    Telegram,
    TwilioSms,
    TwilioCall,
];

/// Why a message was not sent, as its notification says it.
type Sent = Result<(), String>;

const DEVICE_IS_GONE: &str = "The device is gone.";

fn why(error: MessagingError) -> String {
    NotSent::from(error).why
}

fn is_ok(ticket: &ExpoPushTicket) -> Sent {
    if ticket.status == "ok" {
        Ok(())
    } else {
        Err(ticket.message.clone().unwrap_or_default())
    }
}

fn is_delivered(outcome: PushEndpointOutcome) -> Sent {
    match outcome {
        PushEndpointOutcome::Delivered => Ok(()),
        PushEndpointOutcome::UnverifySubscription(_) => Err(DEVICE_IS_GONE.to_owned()),
    }
}

impl Way {
    fn is_a_push(self) -> bool {
        matches!(
            self,
            PushRelay | OwnExpoToken | RelayToExpo | BrowserPush | UnifiedPush
        )
    }

    /// The provider's answer when it takes a message.
    fn taken(self) -> Answer {
        match self {
            PushRelay => Answer::json(200, &json!({ "success": true })),
            OwnExpoToken | RelayToExpo => Answer::json(
                200,
                &json!({ "data": [{ "status": "ok", "id": "a-ticket" }] }),
            ),
            BrowserPush | UnifiedPush => Answer::new(201, ""),
            WhatsApp => Answer::json(200, &json!({ "messages": [{ "id": "wamid.1" }] })),
            Telegram => Answer::json(200, &json!({ "ok": true, "result": { "message_id": 7 } })),
            TwilioSms => Answer::json(201, &json!({ "sid": "SM1", "status": "queued" })),
            TwilioCall => Answer::json(201, &json!({ "sid": "CA1", "status": "queued" })),
        }
    }

    /// The provider's answer when it would refuse the same message again, and its words: the
    /// device is gone, the template is not approved, the number does not exist.
    fn refused(self) -> (Answer, &'static str) {
        let gone = json!({
            "status": "error",
            "message": DEVICE_IS_GONE,
            "details": { "error": "DeviceNotRegistered" },
        });
        match self {
            PushRelay => (Answer::json(410, &gone), DEVICE_IS_GONE),
            OwnExpoToken | RelayToExpo => (
                Answer::json(200, &json!({ "data": [gone] })),
                DEVICE_IS_GONE,
            ),
            BrowserPush | UnifiedPush => (Answer::new(410, ""), DEVICE_IS_GONE),
            WhatsApp => {
                let words = "Template name does not exist in the translation";
                let refusal = json!({ "error": { "code": 132_001, "message": words } });
                (Answer::json(404, &refusal), words)
            }
            Telegram => {
                let words = "Bad Request: chat not found";
                let refusal = json!({ "ok": false, "error_code": 400, "description": words });
                (Answer::json(400, &refusal), words)
            }
            TwilioSms | TwilioCall => {
                let words = "Invalid 'To' Phone Number";
                let refusal = json!({ "code": 21_211, "message": words });
                (Answer::json(400, &refusal), words)
            }
        }
    }

    /// Sends one message to the provider at `base`. It waits `first_wait` before it sends the
    /// message again, and one to a browser or a UnifiedPush app always a second.
    async fn send(self, base: &str, first_wait: Duration) -> Sent {
        match self {
            PushRelay => {
                send_to_expo(ExpoPushClient::through_relay(base, base).with_first_wait(first_wait))
                    .await
            }
            OwnExpoToken => {
                let token = Some("own-token".to_owned());
                let client = ExpoPushClient::new(base, base, token);
                send_to_expo(client.with_first_wait(first_wait)).await
            }
            RelayToExpo => {
                let token = Some("relay-token".to_owned());
                let client = ExpoPushClient::new(base, base, token).with_first_wait(first_wait);
                let ticket = client
                    .send_relay_push(&build_expo_message_json(&push()))
                    .await
                    .map_err(why)?;
                if ticket["status"] == "ok" {
                    Ok(())
                } else {
                    Err(ticket["message"].as_str().unwrap_or_default().to_owned())
                }
            }
            BrowserPush => send_to_browser(base).await,
            UnifiedPush => send_to_distributor(base).await,
            WhatsApp => {
                let mut client = WhatsAppClient::new(base);
                client.tries.first_wait = first_wait;
                client
                    .send_template_message(
                        "t",
                        "1",
                        "+1555",
                        "page",
                        "en",
                        "",
                        &[],
                        &HashMap::new(),
                    )
                    .await
                    .map(drop)
                    .map_err(why)
            }
            Telegram => {
                let mut client = TelegramClient::new(base);
                client.tries.first_wait = first_wait;
                client
                    .send_message("123:token", "42", "API is down", None)
                    .await
                    .map(drop)
                    .map_err(why)
            }
            TwilioSms | TwilioCall => {
                let sid = concat!("AC", "0123456789abcdef0123456789abcdef");
                let base = Some(base.to_owned());
                let mut client = TwilioClient::new(sid, "token", "+15550000000", base);
                client.retry.max_retry_delay = first_wait;
                client.retry.tries.first_wait = first_wait;
                let sent: Result<String, TelephonyError> = if self == TwilioSms {
                    client.send_sms("+1555", "API is down", None).await
                } else {
                    let steps = [TwimlStep::Hangup];
                    client
                        .make_call("+1555", &steps, "en-US", None, None, None)
                        .await
                };
                sent.map(drop).map_err(|error| error.to_string())
            }
        }
    }
}

fn push() -> ExpoPushTarget {
    ExpoPushTarget {
        to: "ExponentPushToken[abc]".to_owned(),
        title: "Incident #7".to_owned(),
        body: "API is down".to_owned(),
        url: None,
        level: PushDeliveryLevel::Critical,
        sound_name: None,
        volume: None,
        platform: ExpoPlatform::Android,
        category_id: None,
        data: BTreeMap::new(),
    }
}

async fn send_to_expo(client: ExpoPushClient) -> Sent {
    let tickets = client.send_batch(&[push()]).await.map_err(why)?;
    is_ok(tickets.first().ok_or("no ticket")?)
}

async fn send_to_browser(base: &str) -> Sent {
    let device = UnifiedPushDeviceKeys::generate().map_err(|error| error.to_string())?;
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
        .map_err(|error| error.to_string())?;
    let outcome = send_web_push(
        base,
        &device.p256dh,
        &device.auth,
        b"API is down",
        "mailto:a@example.com",
        key.as_ref(),
        false,
        "high",
    )
    .await
    .map_err(why)?;
    is_delivered(outcome)
}

async fn send_to_distributor(base: &str) -> Sent {
    let device = UnifiedPushDeviceKeys::generate().map_err(|error| error.to_string())?;
    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let subscription = UnifiedPushSubscription {
        endpoint: base.to_owned(),
        p256dh: device.p256dh.clone(),
        auth: device.auth.clone(),
        distributor: None,
    };
    let here = vec![IpAddr::V4(Ipv4Addr::LOCALHOST)];
    let outcome = send_unified_push(&policy, &subscription, here, b"API is down", "high")
        .await
        .map_err(why)?;
    is_delivered(outcome)
}

/// Runs `check` for every way, all at once: some of them wait for a second each time.
async fn on_every_way<F>(check: impl Fn(Way) -> F) -> TestResult
where
    F: Future<Output = Result<(), String>> + Send + 'static,
{
    let mut checks = JoinSet::new();
    for way in WAYS {
        checks.spawn(check(way));
    }
    while let Some(checked) = checks.join_next().await {
        checked??;
    }
    Ok(())
}

async fn provider(script: Vec<Answer>) -> Result<FakeServer, String> {
    FakeServer::start(script)
        .await
        .map_err(|error| error.to_string())
}

const AT_ONCE: Duration = Duration::from_millis(1);

#[tokio::test]
async fn a_page_goes_out_once_when_its_provider_is_busy_or_fails_for_a_moment() -> TestResult {
    for status in [429, 500, 503] {
        on_every_way(move |way| async move {
            let not_now = Answer::new(status, "not now");
            let server = provider(vec![not_now, way.taken()]).await?;
            assert_eq!(way.send(&server.base, AT_ONCE).await, Ok(()), "{way:?}");
            let bodies: Vec<_> = server.requests().iter().map(|it| it.body.clone()).collect();
            assert_eq!(bodies.len(), 2, "{way:?} after {status}");
            assert_eq!(bodies[0], bodies[1], "{way:?} after {status}");
            Ok(())
        })
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_page_goes_out_once_when_its_provider_is_not_reached_for_a_moment() -> TestResult {
    on_every_way(|way| async move {
        let refused = refused_url().await.map_err(|error| error.to_string())?;
        let base = refused.to_string();
        let starts = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            refused.start_server(vec![way.taken()])
        });
        let sent = way.send(&base, Duration::from_millis(400)).await;
        assert_eq!(sent, Ok(()), "{way:?}");
        let server = starts
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        assert_eq!(server.hits(), 1, "{way:?}");
        Ok(())
    })
    .await
}

/// Twice on the phone is better than not at all; nobody is called or written to twice at once.
#[tokio::test]
async fn only_a_push_that_may_have_arrived_is_sent_again() -> TestResult {
    on_every_way(|way| async move {
        let (base, connections) = hang_up_server().await.map_err(|error| error.to_string())?;
        assert!(way.send(&base, AT_ONCE).await.is_err(), "{way:?}");
        let tries = if way.is_a_push() { 3 } else { 1 };
        assert_eq!(connections.load(Ordering::SeqCst), tries, "{way:?}");

        // What stands between was given no answer in time.
        let server = provider(vec![Answer::new(504, "no answer"), way.taken()]).await?;
        let sent = way.send(&server.base, AT_ONCE).await;
        assert_eq!(sent.is_ok(), way.is_a_push(), "{way:?}: {sent:?}");
        assert_eq!(
            server.hits(),
            if way.is_a_push() { 2 } else { 1 },
            "{way:?}"
        );
        Ok(())
    })
    .await
}

#[tokio::test]
async fn what_the_provider_refuses_for_good_is_not_asked_again() -> TestResult {
    on_every_way(|way| async move {
        let (refusal, words) = way.refused();
        let server = provider(vec![refusal, way.taken()]).await?;
        let said = way.send(&server.base, AT_ONCE).await.err();
        assert!(
            said.as_ref().is_some_and(|said| said.contains(words)),
            "{way:?}: {said:?}"
        );
        assert_eq!(server.hits(), 1, "{way:?}");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_page_that_nobody_took_says_how_often_it_was_tried_and_the_last_answer() -> TestResult {
    on_every_way(|way| async move {
        let (down, words) = match way {
            TwilioSms => (
                Answer::json(
                    503,
                    &json!({ "code": 20_503, "message": "Service unavailable" }),
                ),
                "Service unavailable (tried 3 times)",
            ),
            TwilioCall => (
                Answer::new(503, "<html>down</html>"),
                "Twilio returned HTTP 503 (tried 3 times).",
            ),
            Telegram => (
                Answer::new(503, "<html>down</html>"),
                "Telegram returned HTTP 503 (tried 3 times): Failed to send Telegram message.",
            ),
            PushRelay => (
                Answer::json(503, &json!({ "message": "down for a while" })),
                "The push relay returned HTTP 503 (tried 3 times): down for a while",
            ),
            OwnExpoToken | RelayToExpo => (
                Answer::json(
                    503,
                    &json!({ "errors": [{ "message": "down for a while" }] }),
                ),
                "ExpoPush returned HTTP 503 (tried 3 times): down for a while",
            ),
            BrowserPush => (
                Answer::json(503, &json!({ "message": "down for a while" })),
                "WebPush returned HTTP 503 (tried 3 times): down for a while",
            ),
            WhatsApp => (
                Answer::json(503, &json!({ "error": { "message": "down for a while" } })),
                "WhatsApp returned HTTP 503 (tried 3 times): down for a while",
            ),
            UnifiedPush => (
                Answer::json(503, &json!({ "message": "down for a while" })),
                "UnifiedPush returned HTTP 503 (tried 3 times).",
            ),
        };
        let server = provider(vec![
            Answer::new(500, "failed"),
            Answer::new(500, "failed"),
            down,
        ])
        .await?;
        let said = way
            .send(&server.base, AT_ONCE)
            .await
            .err()
            .unwrap_or_default();
        assert!(said.contains(words), "{way:?}: {said}");
        assert!(
            !said.contains('{') && !said.contains("<html"),
            "{way:?}: {said}"
        );
        assert_eq!(server.hits(), 3, "{way:?}");

        let nobody = refused_url().await.map_err(|error| error.to_string())?;
        let said = way.send(&nobody, AT_ONCE).await.err().unwrap_or_default();
        assert!(said.contains("(tried 3 times)"), "{way:?}: {said}");
        Ok(())
    })
    .await
}

#[tokio::test]
async fn a_provider_is_asked_again_when_it_wants_to_be() -> TestResult {
    on_every_way(|way| async move {
        // Twilio has a rule of its own for what comes too fast.
        let status = if way.is_a_push() { 429 } else { 503 };
        let not_now = Answer::new(status, "not now").with_header("retry-after", "2");
        let server = provider(vec![not_now, way.taken()]).await?;
        let began = Instant::now();
        assert_eq!(way.send(&server.base, AT_ONCE).await, Ok(()), "{way:?}");
        assert!(began.elapsed() >= Duration::from_secs(2), "{way:?}");
        assert_eq!(server.hits(), 2, "{way:?}");
        Ok(())
    })
    .await
}

/// Meta may answer that a message comes too fast with the status of a message that is wrong.
#[tokio::test]
async fn whatsapp_says_by_its_code_that_it_takes_a_message_later() -> TestResult {
    let refusal = |code: i64| Answer::json(400, &json!({ "error": { "code": code } }));
    for (code, is_taken) in [(130_429, true), (131_056, true), (132_001, false)] {
        let server = FakeServer::start(vec![refusal(code), WhatsApp.taken()]).await?;
        let sent = WhatsApp.send(&server.base, AT_ONCE).await;
        assert_eq!(sent.is_ok(), is_taken, "{code}: {sent:?}");
    }
    let server = FakeServer::start(vec![refusal(130_429)]).await?;
    let mut client = WhatsAppClient::new(&server.base);
    client.tries.first_wait = AT_ONCE;
    let error = client
        .send_template_message("t", "1", "+1555", "page", "en", "", &[], &HashMap::new())
        .await
        .err()
        .ok_or("refused")?;
    assert!(
        matches!(
            &error,
            MessagingError::Provider {
                provider,
                status_code: 400,
                tries: 3,
                message,
                code: Some(130_429),
            } if provider == "WhatsApp" && message.is_empty()
        ),
        "{error:?}"
    );
    assert_eq!(error.another_try(), AnotherTry::Soon);
    assert_eq!(
        error.to_string(),
        "WhatsApp returned HTTP 400 (tried 3 times)."
    );
    Ok(())
}
