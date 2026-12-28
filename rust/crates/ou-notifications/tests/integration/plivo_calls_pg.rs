//! A page through Plivo, over PostgreSQL and with a stand-in for Plivo. Plivo calls somebody and
//! asks what to say only when they answer.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use ou_db_pg::DbError;
use ou_notifications::chat_members::{ChatMember, ChatRecordKind};
use ou_notifications::on_call_answers::{AfterKey, KeyPress, OnCallKeypadAnswers};
use ou_notifications::TwimlStep;
use parking_lot::Mutex;
use serde_json::json;
use uuid::Uuid;

use crate::provider_webhooks::{PostTo, Webhook};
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

/// What an account with the token `signed_by` is answered when it posts `fields` to `path`.
async fn asks(
    call: &PagedCall,
    path: &str,
    signed_by: &str,
    fields: &[(&'static str, &str)],
) -> Result<Reply, BoxError> {
    Webhook::by("Plivo", signed_by, path, fields)?
        .post_to(&call.app)
        .await
}

/// What Plivo is told to do.
async fn told(
    call: &PagedCall,
    path: &str,
    fields: &[(&'static str, &str)],
) -> Result<String, BoxError> {
    let reply = asks(call, path, AUTH_TOKEN, fields).await?;
    assert_eq!(reply.status, StatusCode::OK, "{}", reply.text());
    Ok(reply.text())
}

fn say(words: &str) -> String {
    format!(r#"<Speak voice="Polly.Vicki" language="de">{words}</Speak>"#)
}

/// The keys it was told of, each answered with the same words.
#[derive(Debug, Default)]
struct Keys(Mutex<Vec<(Uuid, Option<String>)>>);

#[async_trait]
impl OnCallKeypadAnswers for Keys {
    async fn acknowledge(&self, _: Uuid, _: &[&str], _: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn acknowledge_pressed_late(
        &self,
        _: &ChatMember,
        _: ChatRecordKind,
        _: Uuid,
    ) -> Result<usize, DbError> {
        Ok(0)
    }

    async fn pass_on(&self, _: Uuid) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn resolve(&self, _: Uuid) -> Result<Option<String>, DbError> {
        Ok(None)
    }

    async fn press(&self, press: KeyPress<'_>) -> Result<Option<AfterKey>, DbError> {
        let key = press.key.map(str::to_owned);
        self.0.lock().push((press.timeline_id, key));
        Ok(Some(AfterKey {
            said: "Danke.".to_owned(),
            asked_again: None,
        }))
    }
}

#[tokio::test]
async fn a_page_asks_for_a_key_and_the_call_goes_on_with_what_the_key_did() -> TestResult {
    let Some(call) = paged().await? else {
        return Ok(());
    };
    let keys = Arc::new(Keys::default());
    let answers: Arc<dyn OnCallKeypadAnswers> = keys.clone();
    assert!(call.keypad_answers.fill(answers));
    // As a page asks: its question begins with the page itself.
    let page = [
        TwimlStep::Gather {
            action_url: format!(
                "{PUBLIC_URL}/api/user-notification-log-timeline/call/gather-input/{}?token=signed",
                call.page
            ),
            num_digits: 1,
            timeout_seconds: 7,
            intro_message: "Disk full on db-1. Press 1 to acknowledge.".to_owned(),
            no_input_message: Some("No input received. Good bye.".to_owned()),
        },
        TwimlStep::Hangup,
    ];
    call.place(&page, "de").await?;
    let answer_path = answer_path(&call);
    assert_eq!(
        call.provider.request(0)?.json()?["answer_url"],
        format!("{PUBLIC_URL}/notification{answer_path}")
    );

    let page = say("Disk full on db-1. Press 1 to acknowledge.");
    let nobody = say("No input received. Good bye.");
    let keys_path = format!(
        "/call/pressed-key/{}/{CALL_TOKEN}?token=signed&language=de&voice=Polly.Vicki",
        call.log
    );
    let action = format!("{PUBLIC_URL}/notification{keys_path}").replace('&', "&amp;");
    assert_eq!(
        told(&call, &answer_path, &[("CallStatus", "in-progress")]).await?,
        format!(
            r#"{RESPONSE}<GetInput inputType="dtmf" numDigits="1" executionTimeout="7" method="POST" redirect="true" action="{action}">{page}<Wait length="5"/>{page}</GetInput>{nobody}<Hangup/></Response>"#
        )
    );

    // A key only Plivo can bring.
    let pressed = [("CallStatus", "in-progress"), ("Digits", "1")];
    let forged = asks(&call, &keys_path, "another-token", &pressed).await?;
    assert_eq!(forged.status, StatusCode::FORBIDDEN);
    assert!(keys.0.lock().is_empty());
    let thanks = say("Danke.");
    assert_eq!(
        told(&call, &keys_path, &pressed).await?,
        format!("{RESPONSE}{thanks}<Hangup/></Response>")
    );
    assert_eq!(*keys.0.lock(), [(call.page, Some("1".to_owned()))]);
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
    assert_eq!(told(&call, &answer_path(&call), &[]).await?, words);
    Ok(())
}
