//! A call through Azure Communication Services, over PostgreSQL and with a stand-in for Azure
//! (#17194). Azure only makes the phone ring. When it is answered Azure says so, and is asked to
//! read the page out, to listen for a key and to hang up at the end, by whichever server of the
//! installation it told.

use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_notifications::TwimlStep;
use serde_json::{json, Value};

use crate::router_support::{post_json, BoxError, RecordedAnswers};
use crate::support::Answer;
use crate::telephony_support::{PagedCall, CALL_TOKEN, PAGED, PUBLIC_URL};

type TestResult = Result<(), BoxError>;

const CALLS: &str = "/calling/callConnections";

fn placed() -> Answer {
    Answer::json(201, &json!({ "callConnectionId": "connection-1" }))
}

fn done() -> Answer {
    Answer::new(202, "")
}

/// A call that pages somebody, of a project whose Azure answers `answers`.
async fn paged(answers: Vec<Answer>) -> Result<Option<PagedCall>, BoxError> {
    let (settings, secrets) = account();
    PagedCall::through("Azure Communication Services", settings, &secrets, answers).await
}

/// Azure's event about the call, at the address it was given.
async fn hears(call: &PagedCall, event: &str, mut data: Value) -> TestResult {
    data["callConnectionId"] = json!("connection-1");
    let path = format!(
        "/call/azure-acs-events/{}/{CALL_TOKEN}?providerConfig=project",
        call.log
    );
    let events = json!([{ "type": format!("Microsoft.Communication.{event}"), "data": data }]);
    let reply = post_json(&call.app, &path, &events).await?;
    assert_eq!(reply.status, StatusCode::OK, "{event}: {}", reply.text());
    Ok(())
}

/// What Azure was asked for, in turn.
fn asked(call: &PagedCall) -> Vec<String> {
    let requests = call.provider.requests();
    requests.into_iter().map(|request| request.path).collect()
}

/// The project's settings of its resource, and their secrets.
fn account() -> (Value, Value) {
    (
        json!({
            "endpoint": "https://acme.communication.azure.com/",
            "cognitiveServicesEndpoint": "https://acme-speech.cognitiveservices.azure.com/",
            "fromNumber": "+15550001111",
        }),
        json!({ "accessKey": STANDARD.encode("an access key of Azure") }),
    )
}

/// A page that asks for a key.
fn with_a_question() -> [TwimlStep; 2] {
    [
        TwimlStep::Say {
            message: "Disk full on db-1.".to_owned(),
        },
        TwimlStep::Gather {
            action_url: format!("{PUBLIC_URL}/notification/call/gather"),
            num_digits: 1,
            timeout_seconds: 7,
            intro_message: "Press 1 to acknowledge.".to_owned(),
            no_input_message: None,
        },
    ]
}

fn action(name: &str) -> String {
    format!("{CALLS}/connection-1:{name}")
}

#[tokio::test]
async fn a_page_is_read_out_and_a_key_acknowledges_it() -> TestResult {
    let Some(call) = paged(vec![placed(), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question(), "de").await?;
    let request = call.provider.request(0)?;
    assert_eq!(request.path, CALLS);
    assert_eq!(request.header("host"), "acme.communication.azure.com");
    let body = request.json()?;
    assert_eq!(
        body["callIntelligenceOptions"]["cognitiveServicesEndpoint"],
        "https://acme-speech.cognitiveservices.azure.com"
    );
    assert_eq!(
        body["callbackUri"],
        format!(
            "{PUBLIC_URL}/notification/call/azure-acs-events/{}/{CALL_TOKEN}?providerConfig=project",
            call.log
        )
    );

    // Azure says twice that the call was answered: the page is read out once.
    hears(&call, "CallConnected", json!({})).await?;
    hears(&call, "CallConnected", json!({})).await?;
    assert_eq!(asked(&call), [CALLS.to_owned(), action("recognize")]);
    let body = call.provider.request(1)?.json()?;
    assert_eq!(
        body["playPrompt"]["text"],
        json!({ "text": "Disk full on db-1. Press 1 to acknowledge.", "voiceName": "de-DE-KatjaNeural" })
    );
    assert_eq!(
        body["recognizeOptions"]["initialSilenceTimeoutInSeconds"],
        7
    );
    assert_eq!(
        body["recognizeOptions"]["dtmfOptions"]["maxTonesToCollect"],
        1
    );
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    assert_eq!(call.page_says().await?.as_deref(), Some("Sent"));

    let domain = RecordedAnswers::acknowledging(&call.keypad_answers);
    let pressed = json!({ "recognitionType": "dtmf", "dtmfResult": { "tones": ["one"] } });
    hears(&call, "RecognizeCompleted", pressed).await?;
    assert_eq!(*domain.asked.lock(), [("acknowledge", call.page)]);
    assert_eq!(asked(&call)[2..], [action("terminate")]);
    Ok(())
}

#[tokio::test]
async fn a_call_that_asks_nothing_is_hung_up_once_it_was_read_out() -> TestResult {
    let Some(call) = paged(vec![placed(), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question()[..1], "en").await?;
    hears(&call, "CallConnected", json!({})).await?;
    let body = call.provider.request(1)?.json()?;
    assert_eq!(
        body["playSources"],
        json!([{ "kind": "text", "text": { "text": "Disk full on db-1.", "voiceName": "en-US-JennyNeural" } }])
    );
    assert_eq!(body["playTo"][0]["phoneNumber"]["value"], PAGED);
    hears(&call, "PlayCompleted", json!({})).await?;
    assert_eq!(
        asked(&call),
        [CALLS.to_owned(), action("play"), action("terminate")]
    );
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    Ok(())
}

/// Azure tells whichever server its address leads to, which may be another than the one that
/// placed the call, as a server of the last version did (Node's `azure-acs-call-state`).
#[tokio::test]
async fn any_server_of_the_installation_answers_for_the_call() -> TestResult {
    let Some(call) = paged(vec![done()]).await? else {
        return Ok(());
    };
    let kept = json!({
        "callLogId": call.log.to_string(),
        "endpoint": "https://acme.communication.azure.com",
        "targetPhone": PAGED,
        "spokenText": "Disk full on db-1. Press 1 to acknowledge.",
        "voiceName": "en-US-JennyNeural",
        "gatherNumDigits": 1,
        "gatherTimeoutSeconds": 10,
        "gatherResponseUrl": format!("{PUBLIC_URL}/notification/call/gather"),
    });
    call.shared
        .set(
            &format!("azure-acs-call-state-{}", call.log),
            kept.to_string(),
            std::time::Duration::from_secs(900),
        )
        .await?;
    hears(&call, "CallConnected", json!({})).await?;
    assert_eq!(asked(&call), [action("recognize")]);
    // Nobody presses a key.
    let silence = json!({ "resultInformation": { "code": 400, "subCode": 8510 } });
    hears(&call, "RecognizeFailed", silence).await?;
    assert_eq!(asked(&call)[1..], [action("terminate")]);
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    Ok(())
}

/// The person who answered heard nothing: the call is no page, and the log says why.
#[tokio::test]
async fn a_call_azure_could_not_speak_on_is_a_failed_page() -> TestResult {
    // Azure refuses to speak when it is asked to.
    let why =
        json!({ "error": { "code": "Forbidden", "message": "No access to the speech resource." } });
    let Some(call) = paged(vec![placed(), Answer::json(403, &why), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question(), "en").await?;
    hears(&call, "CallConnected", json!({})).await?;
    let (status, message) = call.log_says().await?;
    assert_eq!(status.as_deref(), Some("Error"));
    let message = message.unwrap_or_default();
    assert!(
        message.contains("No access to the speech resource."),
        "{message}"
    );
    assert_eq!(call.page_says().await?.as_deref(), Some("Error"));
    assert_eq!(asked(&call)[2..], [action("terminate")]);

    // Azure takes the request and says a moment later that it could not.
    let Some(call) = paged(vec![placed(), done()]).await? else {
        return Ok(());
    };
    call.place(&with_a_question(), "en").await?;
    hears(&call, "CallConnected", json!({})).await?;
    assert_eq!(call.log_says().await?.0.as_deref(), Some("Success"));
    let failed = json!({
        "resultInformation": { "code": 400, "subCode": 8565, "message": "Azure AI services refused." }
    });
    hears(&call, "RecognizeFailed", failed).await?;
    let (status, message) = call.log_says().await?;
    assert_eq!(status.as_deref(), Some("Error"));
    assert_eq!(
        message.as_deref(),
        Some("The call was answered, but Azure Communication Services could not read the message out (Azure AI services refused.).")
    );
    assert_eq!(call.page_says().await?.as_deref(), Some("Error"));
    assert_eq!(asked(&call)[2..], [action("terminate")]);
    Ok(())
}
