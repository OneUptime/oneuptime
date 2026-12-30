//! Texts, calls and phone numbers through Twilio's REST API, against a local fake
//! Twilio: what is sent, how Twilio's answers are read, and which requests are sent
//! again (Node `App/FeatureSet/Notification/Utils/TwilioHttpClient.ts`).
use crate::support::{hang_up_server, refused_url, Answer, FakeServer, TestResult};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::{utf16_len, MAX_SMS_LENGTH, TRUNCATED_TEXT_NOTE_PLAIN};
use ou_notifications::tries::{Failure, Tries, WayOut};
use ou_notifications::voice_sms::{
    AvailableNumberSearch, CallWebhooks, OwnedPhoneNumber, TwilioRetryPolicy,
};
use ou_notifications::{TelephonyError, TwilioClient, TwimlStep};
use serde_json::json;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

// concat! keeps GitHub's secret scanning from reading this test value as a real account SID.
const SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");

fn twilio(base: &str) -> TwilioClient {
    let mut client = TwilioClient::new(SID, "auth-token", "+15550000000", Some(base.to_owned()));
    client.retry.max_retry_delay = Duration::from_millis(1);
    client.retry.tries.first_wait = Duration::from_millis(1);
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
        r#"<?xml version="1.0" encoding="UTF-8"?><Response><Say>Incident #42 is open.</Say><Hangup/></Response>"#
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
    // Nobody answered in time what passed on the last: Twilio may have taken it.
    for status in [400, 401, 404, 504] {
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
    assert_eq!(
        error.to_string(),
        "Twilio returned HTTP 429 (tried 6 times)."
    );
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
    client.retry.tries.first_wait = Duration::from_millis(400);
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
    client.retry.tries.first_wait = Duration::from_millis(100);
    let started = Instant::now();
    let error = client
        .send_sms("+1555", "hi", None)
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(error, TelephonyError::NotReached(_)));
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
        tries: Tries {
            first_wait: Duration::from_millis(500),
            begins_within: Duration::from_millis(100),
            ..WayOut::Message.tries()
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
    let error = twilio(&base)
        .send_sms("+1555", "hi", None)
        .await
        .err()
        .ok_or("hung up")?;
    assert!(matches!(error, TelephonyError::Transport(_)));
    assert_eq!(connections.load(Ordering::SeqCst), 1);
    Ok(())
}

/// A search of a country's numbers, for any of them.
fn numbers_of(country_code: &str) -> AvailableNumberSearch<'_> {
    AvailableNumberSearch {
        country_code,
        area_code: None,
        contains: None,
        limit: 2,
    }
}

#[tokio::test]
async fn available_numbers_are_searched_as_asked() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "available_phone_numbers": [
            {
                "phone_number": "+14155550100",
                "friendly_name": "(415) 555-0100",
                "iso_country": "US",
                "locality": "San Francisco",
                "region": "CA",
            },
            { "friendly_name": "no number" },
            { "phone_number": "+14155550101", "locality": null, "region": "" },
            { "phone_number": "+14155550102" }
        ]}),
    )])
    .await?;
    let numbers = twilio(&server.base)
        .search_available_numbers(&AvailableNumberSearch {
            area_code: Some("41 5"),
            contains: Some("55*"),
            ..numbers_of("us")
        })
        .await?;
    let request = server.request(0)?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/AvailablePhoneNumbers/US/Local.json")
    );
    assert_eq!(
        request.query.as_deref(),
        Some("VoiceEnabled=true&AreaCode=41+5&Contains=55*&PageSize=2")
    );
    // No more than were asked for, however many Twilio finds.
    assert_eq!(numbers.len(), 2);
    assert_eq!(numbers[0].friendly_name, "(415) 555-0100");
    assert_eq!(numbers[0].iso_country, "us", "the country that was asked");
    assert_eq!(numbers[0].locality.as_deref(), Some("San Francisco"));
    assert_eq!(numbers[0].region.as_deref(), Some("CA"));
    assert_eq!(numbers[1].phone_number, "+14155550101");
    assert_eq!(numbers[1].friendly_name, "");
    assert_eq!(numbers[1].locality, None);
    assert_eq!(numbers[1].region, None);
    Ok(())
}

#[tokio::test]
async fn a_search_for_any_number_names_neither_area_nor_digits() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(200, &json!({}))]).await?;
    let numbers = twilio(&server.base)
        .search_available_numbers(&numbers_of("GB"))
        .await?;
    assert!(numbers.is_empty());
    assert_eq!(
        server.request(0)?.query.as_deref(),
        Some("VoiceEnabled=true&PageSize=2")
    );
    Ok(())
}

#[tokio::test]
async fn search_refusal_is_read_before_any_json() -> TestResult {
    // An error page that is not JSON is Twilio's refusal, not an unreadable answer.
    let server = FakeServer::start(vec![Answer::new(401, "<html>Unauthorized</html>")]).await?;
    let error = twilio(&server.base)
        .search_available_numbers(&numbers_of("US"))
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
        .search_available_numbers(&numbers_of("US"))
        .await
        .err()
        .ok_or("unreadable")?;
    assert!(matches!(&error, TelephonyError::Transport(m) if m.contains("invalid JSON")));
    Ok(())
}

fn webhooks() -> CallWebhooks {
    CallWebhooks {
        voice: "https://oneuptime.example/voice".to_owned(),
        ended: "https://oneuptime.example/ended".to_owned(),
    }
}

/// What Twilio is told of them.
const WEBHOOKS: &str = "VoiceUrl=https%3A%2F%2Foneuptime.example%2Fvoice&VoiceMethod=POST&StatusCallback=https%3A%2F%2Foneuptime.example%2Fended&StatusCallbackMethod=POST";

#[tokio::test]
async fn number_is_purchased_with_its_webhooks() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        201,
        &json!({ "sid": "PN1", "phone_number": "+14155550100" }),
    )])
    .await?;
    let purchased = twilio(&server.base)
        .purchase_number("4155550100", &webhooks())
        .await?;
    assert_eq!(purchased.sid, "PN1");
    assert_eq!(purchased.phone_number, "+14155550100", "as Twilio names it");
    let request = server.request(0)?;
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/IncomingPhoneNumbers.json")
    );
    assert_eq!(request.body, format!("PhoneNumber=4155550100&{WEBHOOKS}"));
    Ok(())
}

#[tokio::test]
async fn an_owned_number_is_told_its_webhooks() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "sid": "PN1", "phone_number": "+14155550100", "friendly_name": "Support" }),
    )])
    .await?;
    let assigned = twilio(&server.base)
        .assign_existing_number("PN1", &webhooks())
        .await?;
    assert_eq!(assigned.sid, "PN1");
    assert_eq!(assigned.phone_number, "+14155550100");
    let request = server.request(0)?;
    assert_eq!(request.method, "POST");
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/IncomingPhoneNumbers/PN1.json")
    );
    assert_eq!(request.body, WEBHOOKS);
    Ok(())
}

#[tokio::test]
async fn an_answer_that_does_not_name_the_number_is_an_error() -> TestResult {
    // With no id kept for it, a number could never be released.
    let answers = [
        json!({}),
        json!({ "sid": "PN1" }),
        json!({ "sid": "", "phone_number": "+14155550100" }),
    ];
    for answer in answers {
        let server =
            FakeServer::start(vec![Answer::json(201, &answer), Answer::json(200, &answer)]).await?;
        let client = twilio(&server.base);
        let bought = client.purchase_number("+1555", &webhooks()).await;
        assert!(
            matches!(bought, Err(TelephonyError::Transport(_))),
            "{answer}"
        );
        let assigned = client.assign_existing_number("PN1", &webhooks()).await;
        assert!(
            matches!(assigned, Err(TelephonyError::Transport(_))),
            "{answer}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn purchase_refusal_is_a_provider_error() -> TestResult {
    let server = FakeServer::start(vec![Answer::new(400, "number unavailable")]).await?;
    let error = twilio(&server.base)
        .purchase_number("+1555", &webhooks())
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(provider_status(&error), Some(400));
    Ok(())
}

#[tokio::test]
async fn owned_numbers_are_listed_as_twilio_has_them() -> TestResult {
    let server = FakeServer::start(vec![Answer::json(
        200,
        &json!({ "incoming_phone_numbers": [
            {
                "sid": "PN1",
                "phone_number": "+14155550100",
                "friendly_name": "Support",
                "voice_url": "https://elsewhere.example/voice",
            },
            { "sid": "PN2", "phone_number": "+14155550101", "friendly_name": null, "voice_url": "" },
            { "sid": "PN3", "phone_number": "+14155550102" },
            { "sid": "PN4" }
        ]}),
    )])
    .await?;
    let owned =
        |sid: &str, phone_number: &str, name: &str, voice_url: Option<&str>| OwnedPhoneNumber {
            sid: sid.to_owned(),
            phone_number: phone_number.to_owned(),
            friendly_name: name.to_owned(),
            voice_url: voice_url.map(str::to_owned),
        };
    assert_eq!(
        twilio(&server.base).list_owned_numbers().await?,
        [
            owned(
                "PN1",
                "+14155550100",
                "Support",
                Some("https://elsewhere.example/voice")
            ),
            owned("PN2", "+14155550101", "", Some("")),
            owned("PN3", "+14155550102", "", None),
        ]
    );
    let request = server.request(0)?;
    assert_eq!(
        request.path,
        format!("/2010-04-01/Accounts/{SID}/IncomingPhoneNumbers.json")
    );
    assert_eq!(request.query.as_deref(), Some("PageSize=100"));
    Ok(())
}

#[tokio::test]
async fn number_is_released_once() -> TestResult {
    let server = FakeServer::start(vec![
        Answer::new(204, ""),
        Answer::new(404, ""),
        Answer::json(400, &json!({ "code": 20404, "message": "not found" })),
    ])
    .await?;
    let client = twilio(&server.base);
    assert!(client.release_number("PN1").await?);
    assert!(!client.release_number("PN1").await?, "already released");
    assert!(
        !client.release_number("PN1").await?,
        "Twilio's code for a number it does not have"
    );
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
    assert_eq!(client.retry.tries.first_wait, Duration::from_secs(1));
    assert_eq!(client.retry.tries.again_after, Failure::Failed);
}
