//! Texts, calls and phone numbers through Twilio's REST API, against a local fake
//! Twilio: what is sent, how Twilio's answers are read, and which requests are sent
//! again (Node `App/FeatureSet/Notification/Utils/TwilioHttpClient.ts`).

mod support;

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::{utf16_len, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use ou_notifications::messaging_push::NeverReachedRetry;
use ou_notifications::voice_sms::TwilioRetryPolicy;
use ou_notifications::{TelephonyError, TwilioClient, TwimlStep};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};

// concat! keeps GitHub's secret scanning from reading this test value as a real account SID.
const SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");

fn twilio(base: &str) -> TwilioClient {
    let mut client = TwilioClient::new(SID, "auth-token", "+15550000000", Some(base.to_owned()));
    client.retry.max_retry_delay = Duration::from_millis(1);
    client
}

fn created(sid: &str) -> Answer {
    Answer::json(201, &json!({ "sid": sid, "status": "queued" }))
}

fn provider_status(error: &TelephonyError) -> Option<u16> {
    match error {
        TelephonyError::Provider { status_code, .. } => Some(*status_code),
        _ => None,
    }
}

#[tokio::test]
async fn sms_is_posted_to_the_accounts_messages_with_basic_auth() -> TestResult {
    let server = FakeServer::start(vec![created("SM1")]).await?;
    let sid = twilio(&format!("{}/", server.base))
        .send_sms(
            "+15551112222",
            "Monitor API is down.",
            Some("https://cb.example/sms"),
        )
        .await?;
    assert_eq!(sid, "SM1");
    let request = server.request(0)?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/Messages.json")
    );
    assert_eq!(
        request.header("authorization"),
        format!("Basic {}", STANDARD.encode(format!("{SID}:auth-token")))
    );
    assert_eq!(
        request.form(),
        // In the order twilio-node writes them.
        vec![
            ("To".to_owned(), "+15551112222".to_owned()),
            (
                "StatusCallback".to_owned(),
                "https://cb.example/sms#rc=3&rp=ct,5xx".to_owned()
            ),
            ("From".to_owned(), "+15550000000".to_owned()),
            ("Body".to_owned(), "Monitor API is down.".to_owned()),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn sms_body_is_fitted_to_1600_characters() -> TestResult {
    let server = FakeServer::start(vec![created("SM2")]).await?;
    twilio(&server.base)
        .send_sms("+1555", &"word ".repeat(1_000), None)
        .await?;
    let body = server.request(0)?.form_field("Body");
    assert!(utf16_len(&body) <= MAX_SMS_LENGTH);
    assert!(body.ends_with(TRUNCATED_TEXT_NOTE_PLAIN));
    assert!(server.request(0)?.form_field("StatusCallback").is_empty());
    Ok(())
}

#[tokio::test]
async fn call_is_placed_with_fitted_twiml_and_machine_detection() -> TestResult {
    let server = FakeServer::start(vec![created("CA1")]).await?;
    let steps = [
        TwimlStep::Say {
            message: "Incident #42 is open.".to_owned(),
        },
        TwimlStep::Hangup,
    ];
    let sid = twilio(&server.base)
        .make_call(
            "+1555",
            &steps,
            "en-US",
            None,
            Some("https://cb.example/call"),
            Some("https://cb.example/amd"),
        )
        .await?;
    assert_eq!(sid, "CA1");
    let request = server.request(0)?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/Calls.json")
    );
    assert_eq!(
        request.form_field("Twiml"),
        r#"<?xml version="1.0" encoding="UTF-8"?><Response><Say voice="Polly.Joanna" language="en-US">Incident #42 is open.</Say><Hangup/></Response>"#
    );
    assert_eq!(request.form_field("MachineDetection"), "DetectMessageEnd");
    assert_eq!(request.form_field("AsyncAmd"), "true");
    assert_eq!(
        request.form_field("AsyncAmdStatusCallback"),
        "https://cb.example/amd#rc=3&rp=ct,5xx"
    );
    assert_eq!(
        request.form_field("StatusCallback"),
        "https://cb.example/call#rc=3&rp=ct,5xx"
    );
    Ok(())
}

#[tokio::test]
async fn call_without_machine_detection_does_not_ask_for_it() -> TestResult {
    let server = FakeServer::start(vec![created("CA2")]).await?;
    twilio(&server.base)
        .make_call("+1555", &[TwimlStep::Hangup], "en-US", None, None, None)
        .await?;
    let form = server.request(0)?.form();
    assert!(form
        .iter()
        .all(|(k, _)| k != "MachineDetection" && k != "StatusCallback"));
    Ok(())
}

#[tokio::test]
async fn account_sid_cannot_leave_its_path_segment() -> TestResult {
    let server = FakeServer::start(vec![created("SM3")]).await?;
    let mut client = twilio(&server.base);
    client.account_sid = "AC1/../../evil?x=".to_owned();
    client.send_sms("+1555", "hi", None).await?;
    assert_eq!(
        server.request(0)?.path,
        "/2010-04-01/Accounts/AC1%2F%2E%2E%2F%2E%2E%2Fevil%3Fx%3D/Messages.json"
    );
    Ok(())
}

#[tokio::test]
async fn a_message_twilio_took_is_not_sent_again_even_without_a_sid() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(201, "not json")]).await?;
    assert_eq!(
        twilio(&server.base).send_sms("+1555", "hi", None).await?,
        ""
    );
    assert_eq!(server.hits(), 1);
    Ok(())
}

#[tokio::test]
async fn twilio_refusal_is_a_provider_error_and_not_sent_again() -> TestResult {
    for status in [400, 500, 503] {
        let server =
            FakeServer::start(vec![Answer::json(status, &json!({ "message": "nope" }))]).await?;
        let error = twilio(&server.base)
            .send_sms("+1555", "hi", None)
            .await
            .err()
            .ok_or("refused")?;
        assert_eq!(provider_status(&error), Some(status));
        assert!(error.to_string().contains("nope"));
        assert_eq!(server.hits(), 1, "HTTP {status} is never sent again");
    }
    Ok(())
}

#[tokio::test]
async fn too_many_requests_is_sent_again_until_twilio_takes_it() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(429, ""),
        Answer::new(429, ""),
        created("SM4"),
    ])
    .await?;
    assert_eq!(
        twilio(&server.base).send_sms("+1555", "hi", None).await?,
        "SM4"
    );
    assert_eq!(server.hits(), 3);
    let bodies: Vec<_> = server.requests().iter().map(|r| r.body.clone()).collect();
    assert!(
        bodies.iter().all(|b| *b == bodies[0]),
        "the same request each time"
    );
    Ok(())
}

#[tokio::test]
async fn too_many_requests_gives_up_after_five_retries() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(429, "slow down")]).await?;
    let error = twilio(&server.base)
        .send_sms("+1555", "hi", None)
        .await
        .err()
        .ok_or("gave up")?;
    assert_eq!(provider_status(&error), Some(429));
    assert_eq!(server.hits(), 6);
    Ok(())
}

#[tokio::test]
async fn too_many_requests_retries_can_be_turned_off() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(429, "")]).await?;
    let mut client = twilio(&server.base);
    client.retry.max_retries_on_too_many_requests = 0;
    assert!(client.send_sms("+1555", "hi", None).await.is_err());
    assert_eq!(server.hits(), 1);
    Ok(())
}

#[tokio::test]
async fn too_many_requests_waits_are_jittered_below_the_cap() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(429, ""), created("SM5")]).await?;
    let mut client = twilio(&server.base);
    client.retry.max_retry_delay = Duration::from_millis(300);
    let started = Instant::now();
    client.send_sms("+1555", "hi", None).await?;
    // The first re-send waits a random part of min(3s cap, 200ms).
    assert!(started.elapsed() < Duration::from_millis(1_500));
    assert_eq!(server.hits(), 2);
    Ok(())
}

#[tokio::test]
async fn a_request_that_never_reached_twilio_is_sent_again() -> TestResult {
    let refused = refused_url().await?;
    let mut client = twilio(&refused);
    client.retry.never_reached = NeverReachedRetry {
        delays: [Duration::from_millis(400), Duration::from_millis(400)],
        budget: Duration::from_secs(10),
    };
    let late_twilio = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(100)).await;
        refused.start_server(vec![created("SM6")])
    });
    assert_eq!(client.send_sms("+1555", "hi", None).await?, "SM6");
    assert_eq!(late_twilio.await??.hits(), 1);
    Ok(())
}

#[tokio::test]
async fn never_reached_twilio_gives_up_as_a_transport_error() -> TestResult {
    let refused = refused_url().await?;
    let mut client = twilio(&refused);
    client.retry.never_reached = NeverReachedRetry {
        delays: [Duration::from_millis(150), Duration::from_millis(150)],
        budget: Duration::from_secs(10),
    };
    let started = Instant::now();
    let error = client
        .send_sms("+1555", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(error, TelephonyError::Transport(_)));
    assert!(
        started.elapsed() >= Duration::from_millis(300),
        "tried three times"
    );
    Ok(())
}

#[tokio::test]
async fn no_retry_once_the_budget_of_the_first_try_is_spent() -> TestResult {
    let refused = refused_url().await?;
    let mut client = twilio(&refused);
    client.retry = TwilioRetryPolicy {
        never_reached: NeverReachedRetry {
            delays: [Duration::from_millis(500), Duration::from_millis(500)],
            budget: Duration::from_millis(100),
        },
        ..TwilioRetryPolicy::default()
    };
    let started = Instant::now();
    assert!(client.send_sms("+1555", "hi", None).await.is_err());
    assert!(started.elapsed() < Duration::from_millis(500));
    Ok(())
}

#[tokio::test]
async fn a_request_twilio_may_have_taken_is_never_sent_again() -> TestResult {
    let (base, connections) = hang_up_server().await?;
    let mut client = twilio(&base);
    client.retry.never_reached.delays = [Duration::from_millis(1), Duration::from_millis(1)];
    let error = client
        .send_sms("+1555", "hi", None)
        .await
        .err()
        .ok_or("hung up")?;
    assert!(matches!(error, TelephonyError::Transport(_)));
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    Ok(())
}

#[tokio::test]
async fn available_numbers_are_searched_by_country_and_area_code() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "available_phone_numbers": [
            { "phone_number": "+14155550100", "friendly_name": "(415) 555-0100", "iso_country": "US" },
            { "phone_number": "+14155550101" },
            { "friendly_name": "no number" }
        ]}),
    )])
    .await?;
    let numbers = twilio(&server.base)
        .search_available_numbers(" us ", Some("41 5"))
        .await?;
    let request = server.request(0)?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/AvailablePhoneNumbers/US/Local.json")
    );
    assert_eq!(request.query.as_deref(), Some("AreaCode=41%205"));
    assert_eq!(numbers.len(), 2);
    assert_eq!(numbers[0].friendly_name, "(415) 555-0100");
    assert_eq!(numbers[0].iso_country, "US");
    assert_eq!(numbers[1].phone_number, "+14155550101");
    assert_eq!(numbers[1].friendly_name, "");
    assert_eq!(numbers[1].iso_country, " us ");
    Ok(())
}

#[tokio::test]
async fn search_without_an_area_code_asks_for_none() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    let client = twilio(&server.base);
    assert!(client
        .search_available_numbers("GB", None)
        .await?
        .is_empty());
    assert!(client
        .search_available_numbers("GB", Some(""))
        .await?
        .is_empty());
    assert!(server.requests().iter().all(|r| r.query.is_none()));
    Ok(())
}

#[tokio::test]
async fn search_refusal_is_read_before_any_json() -> TestResult {
    // An error page that is not JSON is Twilio's refusal, not an unreadable answer.
    let server = FakeServer::start(vec![Answer::new(401, "<html>Unauthorized</html>")]).await?;
    let error = twilio(&server.base)
        .search_available_numbers("US", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(provider_status(&error), Some(401));
    Ok(())
}

#[tokio::test]
async fn unreadable_search_answer_is_a_transport_error() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(200, "{ not json")]).await?;
    let error = twilio(&server.base)
        .search_available_numbers("US", None)
        .await
        .err()
        .ok_or("unreadable")?;
    assert!(matches!(&error, TelephonyError::Transport(m) if m.contains("invalid JSON")));
    Ok(())
}

#[tokio::test]
async fn number_is_purchased_with_its_voice_url() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        201,
        &json!({ "sid": "PN1", "phone_number": "+14155550100" }),
    )])
    .await?;
    let purchased = twilio(&server.base)
        .purchase_number("+14155550100", Some("https://oneuptime.example/voice"))
        .await?;
    assert_eq!(purchased.sid, "PN1");
    assert_eq!(purchased.phone_number, "+14155550100");
    let request = server.request(0)?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/IncomingPhoneNumbers.json")
    );
    assert_eq!(request.form_field("PhoneNumber"), "+14155550100");
    assert_eq!(
        request.form_field("VoiceUrl"),
        "https://oneuptime.example/voice"
    );
    Ok(())
}

#[tokio::test]
async fn purchase_answer_without_details_keeps_the_number_asked_for() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(201, &json!({}))]).await?;
    let purchased = twilio(&server.base).purchase_number("+1555", None).await?;
    assert_eq!(purchased.sid, "");
    assert_eq!(purchased.phone_number, "+1555");
    assert!(server
        .request(0)?
        .form()
        .iter()
        .all(|(k, _)| k != "VoiceUrl"));
    Ok(())
}

#[tokio::test]
async fn purchase_refusal_is_a_provider_error() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(400, "number unavailable")]).await?;
    let error = twilio(&server.base)
        .purchase_number("+1555", None)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(provider_status(&error), Some(400));
    Ok(())
}

#[tokio::test]
async fn number_is_released_once() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(204, ""), Answer::new(404, "")]).await?;
    let client = twilio(&server.base);
    assert!(client.release_number("PN1").await?);
    assert!(!client.release_number("PN1").await?, "already released");
    let request = server.request(0)?;
    assert_eq!(request.method, "DELETE");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/IncomingPhoneNumbers/PN1.json")
    );
    Ok(())
}

#[tokio::test]
async fn release_names_one_number_and_reports_refusals() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(500, "down")]).await?;
    let error = twilio(&server.base)
        .release_number("PN1/../../Messages")
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(provider_status(&error), Some(500));
    assert_eq!(
        server.request(0)?.path,
        format!(
            "/2010-04-01/Accounts/{SID}/IncomingPhoneNumbers/PN1%2F%2E%2E%2F%2E%2E%2FMessages.json"
        )
    );
    Ok(())
}

#[test]
fn twilio_is_api_twilio_com_unless_told_otherwise() {
    let client = TwilioClient::new(SID, "t", "+1", None);
    assert_eq!(client.base_url, "https://api.twilio.com");
    assert_eq!(client.retry, TwilioRetryPolicy::default());
    assert_eq!(client.retry.max_retries_on_too_many_requests, 5);
    assert_eq!(client.retry.max_retry_delay, Duration::from_secs(3));
    assert_eq!(
        client.retry.never_reached.delays,
        [Duration::from_secs(1), Duration::from_secs(2)]
    );
}
