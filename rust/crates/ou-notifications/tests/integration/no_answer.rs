//! Why a message found nobody, as its log says it (#18157, #17817): each reason by its name, and
//! never the address it was sent to, which for a phone, a browser or a bot is a secret.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::time::Duration;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use ou_http_kit::testing::{https_server, run_again, TestCa};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_notifications::another_try::AnotherTry;
use ou_notifications::custom_channel::{
    send_custom_channel, CustomChannelConfig, CustomChannelFailure,
};
use ou_notifications::push_support::{
    send_push_to_device, DevicePushMessage, SinglePushDispatchResult, VapidKeyPair,
};
use ou_notifications::{ExpoPushClient, PushDeliveryLevel, TelegramClient, UnifiedPushDeviceKeys};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use crate::support::{hang_up_server, refused_url, Answer};

/// Whom the push services are told sends.
const VAPID_SUBJECT: &str = "https://oneuptime.example.com";

type TestError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// Longer than any answer here takes.
const PATIENT: Duration = Duration::from_secs(60);

/// What a message to a Telegram at `base` that gets no answer within `limit` is told as.
async fn told_of_telegram(base: &str, limit: Duration) -> Result<String, TestError> {
    let asked = TelegramClient::new(base)
        .call_bot_api("123:BOT-SECRET", "getMe", &json!({}), limit)
        .await;
    let told = asked.err().ok_or("nobody was to answer")?.to_string();
    assert!(!told.contains("SECRET"), "{told}");
    Ok(told)
}

/// The address of a server that takes every connection and never says a word. It lives as long as
/// its listener.
async fn silent_server() -> Result<(TcpListener, String), TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    Ok((listener, base))
}

#[tokio::test]
async fn each_reason_is_told_by_its_name() -> TestResult {
    let nobody = refused_url().await?;
    let (_listener, silent) = silent_server().await?;
    let (hangs_up, _) = hang_up_server().await?;
    let (untrusted, _) = https_server(&TestCa::new("Nobody's CA")?, &["127.0.0.1"]).await?;
    let speaks_http = server_answering("HTTP/1.1 400 Bad Request\r\n\r\n").await?;
    let quick = Duration::from_millis(300);
    for (base, limit, why) in [
        (&*nobody, PATIENT, "the connection was refused"),
        (silent.as_str(), quick, "it did not answer in time"),
        (hangs_up.as_str(), PATIENT, "the connection broke off"),
        (
            untrusted.as_str(),
            PATIENT,
            "its certificate is self-signed, or signed by a CA that is not trusted",
        ),
        (
            &*speaks_http.replacen("http:", "https:", 1),
            PATIENT,
            "it could not be connected to",
        ),
    ] {
        assert_eq!(
            told_of_telegram(base, limit).await?,
            format!("Telegram could not be reached: {why}.")
        );
    }
    // Whether the name is unknown or could not be asked for depends on the machine's DNS server.
    let told = told_of_telegram("http://telegram.invalid", PATIENT).await?;
    assert!(
        [
            "Telegram could not be reached: its host name was not found.",
            "Telegram could not be reached: its host name could not be looked up.",
        ]
        .contains(&told.as_str()),
        "{told}"
    );
    Ok(())
}

/// Set in a child of the next test: the address it asks, and why nobody answers there.
const CASE: &str = "OU_TEST_NO_ANSWER_CASE";

/// The address of a server, or a proxy, that answers whatever it is asked with `answer`.
async fn server_answering(answer: &'static str) -> Result<String, TestError> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        while let Ok((mut connection, _)) = listener.accept().await {
            let mut asked = [0_u8; 4096];
            let _ = connection.read(&mut asked).await;
            let _ = connection.write_all(answer.as_bytes()).await;
        }
    });
    Ok(address)
}

#[tokio::test]
async fn what_the_outbound_proxy_refused_is_told_and_not_which_proxy_it_is() -> TestResult {
    if let Ok(case) = std::env::var(CASE) {
        let (base, why) = case.split_once(' ').ok_or("no reason")?;
        assert_eq!(
            told_of_telegram(base, PATIENT).await?,
            format!("Telegram could not be reached: {why}.")
        );
        return Ok(());
    }
    let wants_a_login = server_answering(
        "HTTP/1.1 407 Proxy Authentication Required\r\nproxy-authenticate: Basic\r\ncontent-length: 0\r\n\r\n",
    )
    .await?;
    // Its own words name it, and are not told.
    let refuses =
        server_answering("HTTP/1.1 403 Blocked by proxy.internal\r\ncontent-length: 0\r\n\r\n")
            .await?;
    let hangs_up = server_answering("").await?;
    let nobody = refused_url().await?;
    let not_reached = "the outbound proxy could not be reached";
    for (proxy, base, why) in [
        (
            &*wants_a_login,
            "https://telegram.example.com",
            "the outbound proxy answered 407 and did not accept the user name and password it was given",
        ),
        (
            refuses.as_str(),
            "https://telegram.example.com",
            "the outbound proxy answered 403 Forbidden and did not open a connection to it",
        ),
        (
            &*hangs_up,
            "https://telegram.example.com",
            "the outbound proxy did not open a connection to it",
        ),
        (&*nobody, "https://telegram.example.com", not_reached),
        (&*nobody, "http://telegram.example.com", not_reached),
    ] {
        let proxy = OsString::from(proxy);
        run_again(
            "no_answer::what_the_outbound_proxy_refused_is_told_and_not_which_proxy_it_is",
            &[
                ("HTTPS_PROXY", proxy.clone()),
                ("HTTP_PROXY", proxy),
                (CASE, format!("{base} {why}").into()),
            ],
            &[
                "https_proxy",
                "http_proxy",
                "ALL_PROXY",
                "all_proxy",
                "NO_PROXY",
                "no_proxy",
            ],
        )
        .await?;
    }
    Ok(())
}

/// What becomes of a push to a device of this `kind` whose address is `endpoint`.
async fn push_to(
    kind: &str,
    endpoint: &str,
    only_push_services: bool,
) -> Result<SinglePushDispatchResult, TestError> {
    let device = UnifiedPushDeviceKeys::generate()?;
    let subscription = json!({
        "endpoint": endpoint,
        "keys": { "p256dh": device.p256dh, "auth": device.auth },
    });
    send_to_device(kind, &subscription.to_string(), only_push_services).await
}

async fn send_to_device(
    kind: &str,
    device_token: &str,
    only_push_services: bool,
) -> Result<SinglePushDispatchResult, TestError> {
    let key = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())?;
    let vapid = VapidKeyPair {
        public_key: String::new(),
        private_key: String::new(),
        pkcs8_der: key.as_ref().to_vec(),
    };
    let nowhere = "http://127.0.0.1:9";
    let policy = SsrfPolicy {
        allow_private_networks: true,
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    };
    let message = DevicePushMessage {
        device_token,
        device_type: Some(kind),
        title: "API is down",
        body: "A new incident has been created.",
        url: None,
        level: PushDeliveryLevel::Critical,
        sound_name: None,
        volume: None,
        category_id: None,
        data: BTreeMap::new(),
        tag: None,
        icon: None,
        badge: None,
        require_interaction: true,
    };
    let sent = send_push_to_device(
        &message,
        &ExpoPushClient::new(nowhere, nowhere, None),
        Some(&vapid),
        VAPID_SUBJECT,
        only_push_services,
        &policy,
    )
    .await;
    assert!(!sent.accepted, "{sent:?}");
    // The push log, the line of the page and the server's own health all quote these words.
    assert!(!sent.status_message.contains("SECRET"), "{sent:?}");
    Ok(sent)
}

#[tokio::test]
async fn no_log_has_the_address_of_a_phone_or_a_browser() -> TestResult {
    // Nobody answers there.
    let nobody = refused_url().await?;
    let endpoint = format!("{nobody}/wpush/v2/gAAAAAB-SECRET?up=1&token=DEVICE-SECRET%3D");
    let (browser, phone) = tokio::try_join!(
        push_to("web", &endpoint, false),
        push_to("unifiedpush", &endpoint, false)
    )?;
    for (sent, who) in [
        (browser, "The browser's push service"),
        (phone, "The UnifiedPush server"),
    ] {
        assert_eq!(
            sent.status_message,
            format!("{who} could not be reached: the connection was refused (tried 3 times).")
        );
        assert_eq!(sent.another_try, AnotherTry::Soon);
    }

    // Whoever answers there says the address back, as a whole, in parts and decoded: WebPush
    // keeps structured JSON reason fields with secrets scrubbed, and both WebPush and UnifiedPush
    // drop unrecognized raw plain-text bodies.
    let said = |base: &str| {
        format!("{base}/wpush/v2/gAAAAAB-SECRET?token=DEVICE-SECRET%3D: no gAAAAAB-SECRET, no DEVICE-SECRET= is known")
    };
    {
        let place = refused_url().await?;
        let (base, says) = (place.to_string(), said(&place));
        let _server = place.start_server(vec![Answer::new(
            400,
            json!({ "reason": says }).to_string(),
        )])?;
        let endpoint = format!("{base}/wpush/v2/gAAAAAB-SECRET?token=DEVICE-SECRET%3D");
        let told = push_to("web", &endpoint, false).await?.status_message;
        assert_eq!(
            told,
            "WebPush returned HTTP 400: [redacted]: no •••, no ••• is known"
        );
    }
    for (kind, provider) in [("web", "WebPush"), ("unifiedpush", "UnifiedPush")] {
        let place = refused_url().await?;
        let (base, says) = (place.to_string(), said(&place));
        let _server = place.start_server(vec![Answer::new(400, says)])?;
        let endpoint = format!("{base}/wpush/v2/gAAAAAB-SECRET?token=DEVICE-SECRET%3D");
        let told = push_to(kind, &endpoint, false).await?.status_message;
        assert_eq!(told, format!("{provider} returned HTTP 400."));
    }

    // A browser with an address that is no push service's, and one whose address cannot be read.
    let elsewhere = push_to("web", "https://push.example.com/v2/DEVICE-SECRET", true).await?;
    assert_eq!(
        elsewhere.status_message,
        "invalid messaging input: Web Push endpoint 'https://push.example.com/•••' is not on an allowed browser push service host"
    );
    let device = UnifiedPushDeviceKeys::generate()?;
    let keys = json!({ "p256dh": device.p256dh, "auth": device.auth });
    for unreadable in [
        json!({ "endpoint": "push.example.com/DEVICE-SECRET", "keys": keys }),
        json!({ "endpoint": ["https://push.example.com/DEVICE-SECRET"], "keys": keys }),
        json!("DEVICE-SECRET"),
    ] {
        send_to_device("web", &unreadable.to_string(), false).await?;
        send_to_device("unifiedpush", &unreadable.to_string(), false).await?;
    }
    Ok(())
}

/// How a page to the custom channel at `url` failed, what its notification says, and when it is
/// sent again.
async fn page_to_channel(
    url: &str,
) -> Result<(CustomChannelFailure, String, AnotherTry), TestError> {
    let channel = CustomChannelConfig {
        id: None,
        name: "Pager app".to_owned(),
        transport: "http".to_owned(),
        webhook_url: Some(url.to_owned()),
        secret: None,
        delivery_health: None,
        mqtt: None,
    };
    let policy = allowing_this_machine();
    let payload = json!({ "event": "on-call.incident.created" });
    let at_once = Some([Duration::ZERO; 2]);
    let sent = send_custom_channel(&policy, &channel, "Incident", &payload, at_once).await;
    let failure = sent.failure.ok_or("was delivered")?;
    Ok((failure, sent.status_message, sent.another_try))
}

fn allowing_this_machine() -> SsrfPolicy {
    SsrfPolicy {
        allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
        ..SsrfPolicy::default()
    }
}

/// Words that once decided the reason, wherever they stood.
const PATH: &str = "private/tls/timeout/dns/not found";

#[tokio::test]
async fn a_custom_channel_fails_for_what_happened_and_not_for_a_word_in_its_address() -> TestResult
{
    let nobody = refused_url().await?;
    let (hangs_up, _) = hang_up_server().await?;
    let (untrusted, _) = https_server(&TestCa::new("Nobody's CA")?, &["127.0.0.1"]).await?;
    for (base, failure, why, again) in [
        (
            &*nobody,
            CustomChannelFailure::ConnectionRefused,
            "connection refused",
            AnotherTry::Soon,
        ),
        (
            untrusted.as_str(),
            CustomChannelFailure::Certificate,
            "TLS certificate rejected",
            AnotherTry::Soon,
        ),
        (
            hangs_up.as_str(),
            CustomChannelFailure::NoAnswer,
            "the connection broke off",
            AnotherTry::Seldom,
        ),
        (
            "http://private-tls-timeout.invalid",
            CustomChannelFailure::HostNotFound,
            "host name not found",
            AnotherTry::Soon,
        ),
        // An address that OneUptime may not call.
        (
            "http://10.0.0.1",
            CustomChannelFailure::UrlRefused,
            "URL refused by network safety rules",
            AnotherTry::Never,
        ),
    ] {
        assert_eq!(
            page_to_channel(&format!("{base}/{PATH}")).await?,
            (
                failure,
                format!("Custom channel \"Pager app\" failed: {why}."),
                again
            )
        );
    }
    Ok(())
}

/// The clock runs ahead while everybody waits, so the three tries of ten seconds pass at once.
#[tokio::test(start_paused = true)]
async fn a_custom_channel_that_takes_too_long_is_told_so() -> TestResult {
    let (_listener, silent) = silent_server().await?;
    assert_eq!(
        page_to_channel(&format!("{silent}/{PATH}")).await?,
        (
            CustomChannelFailure::Timeout,
            "Custom channel \"Pager app\" failed: no answer in time.".to_owned(),
            AnotherTry::Seldom
        )
    );
    Ok(())
}

/// A signed webhook's log and its answer say it too.
#[tokio::test]
async fn a_webhook_nobody_answers_says_why() -> TestResult {
    let nobody = refused_url().await?;
    let here = vec![std::net::Ipv4Addr::LOCALHOST.into()];
    let sent = ou_notifications::send_signed_webhook(
        &allowing_this_machine(),
        &format!("{nobody}/hooks/WEBHOOK-SECRET"),
        here,
        None,
        None,
        &Value::Null,
        [Duration::ZERO; 2],
    )
    .await?;
    assert_eq!(
        sent.error.as_deref(),
        Some("Webhook endpoint could not be reached: the connection was refused (tried 3 times).")
    );
    Ok(())
}
