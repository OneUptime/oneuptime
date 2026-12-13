//! Twilio calls and texts pinned to the form twilio-node posts for the
//! parameters Node's `CallService.makeCall` and `SmsService` give it
//! (`tests/fixtures/node_voice_sms/twilio.json`): its fields in their order, the
//! status callback asked for when a call completes, and answering-machine
//! detection run alongside the call. twilio-node ran with its HTTP client
//! replaced, so nothing was sent. The fixture names the account as
//! `{{ACCOUNT_SID}}`, filled in here, so no account SID is committed.

mod support;

use ou_notifications::TwilioClient;
use serde::Deserialize;
use serde_json::json;
use support::{Answer, FakeServer, TestResult};

/// The fixture's account, written as `{{ACCOUNT_SID}}` in it.
const ACCOUNT_SID: &str = concat!("AC", "0123456789abcdef0123456789abcdef");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    account_sid: String,
    cases: Vec<Case>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Case {
    name: String,
    kind: String,
    status_callback_url: Option<String>,
    voicemail_callback_url: Option<String>,
    twiml: Option<String>,
    body: Option<String>,
    request: NodeRequest,
}

#[derive(Deserialize)]
struct NodeRequest {
    uri: String,
    form: String,
}

#[tokio::test]
async fn twilio_is_posted_the_form_node_posts() -> TestResult {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/node_voice_sms/twilio.json"
    );
    let text = std::fs::read_to_string(path)?.replace("{{ACCOUNT_SID}}", ACCOUNT_SID);
    let fixture: Fixture = serde_json::from_str(&text)?;
    assert_eq!(fixture.cases.len(), 5);
    for case in fixture.cases {
        let created = Answer::json(201, &json!({ "sid": "CA0001", "status": "queued" }));
        let server = FakeServer::start(vec![created]).await?;
        let client = TwilioClient::new(
            fixture.account_sid.clone(),
            "token",
            "+15550001111",
            Some(server.base.clone()),
        );
        let sid = if case.kind == "call" {
            // The steps of Node's TwiML: what it says, as Twilio is handed it.
            let twiml = client
                .make_call(
                    "+15550002222",
                    &[],
                    "en-US",
                    None,
                    case.status_callback_url.as_deref(),
                    case.voicemail_callback_url.as_deref(),
                )
                .await;
            twiml?
        } else {
            client
                .send_sms(
                    "+15550002222",
                    case.body.as_deref().unwrap_or_default(),
                    case.status_callback_url.as_deref(),
                )
                .await?
        };
        assert_eq!(sid, "CA0001");
        let request = server.request(0)?;
        let node_path = url::Url::parse(&case.request.uri)?.path().to_owned();
        assert_eq!(request.path, node_path, "{}", case.name);
        let node_form: Vec<(String, String)> =
            url::form_urlencoded::parse(case.request.form.as_bytes())
                .into_owned()
                .collect();
        let mut rust_form = request.form();
        // The TwiML is pinned by its own tests: here only where it goes.
        if let (Some(node_twiml), Some(field)) = (
            case.twiml.as_deref(),
            rust_form.iter_mut().find(|(k, _)| k == "Twiml"),
        ) {
            field.1 = node_twiml.to_owned();
        }
        assert_eq!(rust_form, node_form, "{}", case.name);
    }
    Ok(())
}
