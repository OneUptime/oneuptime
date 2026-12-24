//! A page through Plivo, over PostgreSQL and with a stand-in for Plivo. Plivo calls somebody and
//! asks what to say only when they answer. It brings the key they press to the same address.

use std::time::Duration;

use axum::http::StatusCode;
use ou_notifications::TwimlStep;
use serde_json::json;

use crate::provider_webhooks::Webhook;
use crate::router_support::{BoxError, Reply};
use crate::support::Answer;
use crate::telephony_support::{PagedCall, CALL_TOKEN, PUBLIC_URL};

type TestResult = Result<(), BoxError>;

const AUTH_TOKEN: &str = "the-token-plivo-signs-with";
const RESPONSE: &str = r#"<?xml version="1.0" encoding="UTF-8"?><Response>"#;

async fn paged() -> Result<Option<PagedCall>, BoxError> {
    let settings =
        json!({ "authId": "MA1", "fromNumber": "+15550001111", "callVoice": "Polly.Vicki" });
    let secrets = json!({ "authToken": AUTH_TOKEN });
    let taken = Answer::json(201, &json!({ "request_uuid": "request-1" }));
    PagedCall::through("Plivo", settings, &secrets, vec![taken]).await
}

fn answer_path(call: &PagedCall) -> String {
    format!(
        "/call/plivo-answer/{}/{CALL_TOKEN}?providerConfig=project",
        call.log
    )
}

/// What an account with the token `signed_by` is answered when it posts `fields` about the call.
async fn asks(
    call: &PagedCall,
    signed_by: &str,
    fields: &[(&'static str, &str)],
) -> Result<Reply, BoxError> {
    Webhook::by("Plivo", signed_by, &answer_path(call), fields)?
        .post_to(&call.app)
        .await
}

/// What Plivo is told to do.
async fn told(call: &PagedCall, fields: &[(&'static str, &str)]) -> Result<String, BoxError> {
    let reply = asks(call, AUTH_TOKEN, fields).await?;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    Ok(reply.text())
}

#[tokio::test]
async fn a_page_asks_for_a_key_and_the_key_acknowledges_it() -> TestResult {
    let Some(call) = paged().await? else {
        return Ok(());
    };
    // As a page asks: its question begins with the page itself.
    let page = [
        TwimlStep::Gather {
            action_url: format!("{PUBLIC_URL}/api/user-notification-log-timeline/call"),
            num_digits: 1,
            timeout_seconds: 7,
            intro_message: "Disk full on db-1. Press 1 to acknowledge.".to_owned(),
            no_input_message: Some("No input received. Good bye.".to_owned()),
        },
        TwimlStep::Hangup,
    ];
    call.place(&page, "de").await?;
    let answer_url = format!("{PUBLIC_URL}/notification{}", answer_path(&call));
    assert_eq!(call.provider.request(0)?.json()?["answer_url"], answer_url);

    let say = |words: &str| format!(r#"<Speak voice="Polly.Vicki" language="de">{words}</Speak>"#);
    let page = say("Disk full on db-1. Press 1 to acknowledge.");
    let nobody = say("No input received. Good bye.");
    assert_eq!(
        told(&call, &[("CallStatus", "in-progress")]).await?,
        format!(
            r#"{RESPONSE}<GetInput inputType="dtmf" numDigits="1" executionTimeout="7" method="POST" redirect="true" action="{answer_url}">{page}<Wait length="5"/>{page}</GetInput>{nobody}<Hangup/></Response>"#
        )
    );
    assert_eq!(call.page_says().await?.as_deref(), Some("Sent"));

    // A key only Plivo can bring.
    let pressed = [("CallStatus", "in-progress"), ("Digits", "1")];
    let forged = asks(&call, "another-token", &pressed).await?;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert_eq!(call.page_says().await?.as_deref(), Some("Sent"));
    assert_eq!(
        told(&call, &pressed).await?,
        format!("{RESPONSE}<Hangup/></Response>")
    );
    assert_eq!(call.page_says().await?.as_deref(), Some("Acknowledged"));
    Ok(())
}

/// Plivo asks whichever server its address leads to, which may be another than the one that
/// placed the call, as a server of the last version did (Node's `plivo-answer-xml`).
#[tokio::test]
async fn any_server_of_the_installation_says_what_a_call_is_to_say() -> TestResult {
    let Some(call) = paged().await? else {
        return Ok(());
    };
    let words = format!("{RESPONSE}<Speak>Disk full on db-1.</Speak><Hangup/></Response>");
    let key = format!("plivo-answer-xml-{}", call.log);
    call.shared
        .set(&key, words.clone(), Duration::from_secs(600))
        .await?;
    assert_eq!(told(&call, &[]).await?, words);
    Ok(())
}
