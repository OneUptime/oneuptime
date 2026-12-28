//! What a key does that a provider reports of the call that pages somebody (#17649): what the
//! call offered, and nothing else.

use async_trait::async_trait;
use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_db_pg::DbError;
use ou_notifications::chat_members::{ChatMember, ChatRecordKind};
use ou_notifications::on_call_answers::{AfterKey, KeyPress, OnCallKeypadAnswers};
use parking_lot::Mutex;
use serde_json::json;
use uuid::Uuid;

use crate::provider_reports_pg::{Installation, SECRET, TOKEN};
use crate::provider_webhooks::Webhook;
use crate::router_support::BoxError;

type TestResult = Result<(), BoxError>;

const GATEWAY: &str = "SIP Voice Gateway";

/// Stands in for the incidents domain, which answers a key pressed on a page's call: it
/// acknowledges and passes on every page.
#[derive(Debug, Default)]
pub(super) struct Domain {
    /// What it was asked, in order, and for which notification.
    asked: Mutex<Vec<(&'static str, Uuid)>>,
    /// Why no record is resolved when a key asks for it. Nothing when it is.
    refuses: Mutex<Option<&'static str>>,
}

#[async_trait]
impl OnCallKeypadAnswers for Domain {
    async fn acknowledge(&self, timeline_id: Uuid, _: &[&str], _: &str) -> Result<bool, DbError> {
        self.asked.lock().push(("acknowledge", timeline_id));
        Ok(true)
    }

    async fn acknowledge_pressed_late(
        &self,
        _: &ChatMember,
        _: ChatRecordKind,
        _: Uuid,
    ) -> Result<usize, DbError> {
        Ok(0)
    }

    async fn pass_on(&self, timeline_id: Uuid) -> Result<bool, DbError> {
        self.asked.lock().push(("pass on", timeline_id));
        Ok(true)
    }

    async fn resolve(&self, timeline_id: Uuid) -> Result<Option<String>, DbError> {
        self.asked.lock().push(("resolve", timeline_id));
        Ok(self.refuses.lock().map(str::to_owned))
    }

    async fn press(&self, _: KeyPress<'_>) -> Result<Option<AfterKey>, DbError> {
        Ok(None)
    }
}

/// The gateway answered the key while the call went on, and tells of it with the end of the call
/// only for the log.
#[tokio::test]
async fn a_key_that_was_answered_during_the_call_is_not_answered_again() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    for key in ["1", "2", "3"] {
        let call = installation.paged_through(GATEWAY, true).await?;
        let report = json!({
            "callId": call.id, "status": "answered", "sipStatusCode": 200, "dtmfDigit": key,
            "keyIsAnswered": true, "durationSeconds": 9,
        });
        let path = format!("/call/sip-status-callback/{}/{TOKEN}", call.id);
        let report = Webhook::with_json(GATEWAY, SECRET, &path, &report)?;
        assert_eq!(installation.answers(&report).await?, StatusCode::OK);
        assert!(installation.domain.asked.lock().is_empty());
        let says: Option<String> =
            sqlx::query_scalar(r#"SELECT "statusMessage" FROM "CallLog" WHERE "_id" = $1"#)
                .bind(call.id)
                .fetch_one(&installation.pool)
                .await?;
        assert!(says.is_some_and(|says| says.contains(&format!("DTMF {key}"))));
    }
    Ok(())
}

/// `provider`'s report that `key` was pressed on the call whose log is `id`.
fn pressed(provider: &str, id: Uuid, key: &str) -> Result<Webhook, String> {
    match provider {
        GATEWAY => {
            let report = json!({
                "callId": id, "status": "answered", "sipStatusCode": 200, "dtmfDigit": key,
                "statusMessage": format!("Call answered; callee pressed DTMF {key}."),
                "durationSeconds": 9,
            });
            let path = format!("/call/sip-status-callback/{id}/{TOKEN}");
            Webhook::with_json(provider, SECRET, &path, &report)
        }
        "Sinch" => {
            let menu = json!({ "type": "return", "value": key });
            let event =
                json!({ "event": "pie", "callid": format!("sent-{id}"), "menuResult": menu });
            let secret = format!("key-1:{}", STANDARD.encode(SECRET));
            Webhook::with_json(provider, &secret, "/call/sinch-voice-callback", &event)
        }
        _ => {
            let tones = match key {
                "1" => ["one"],
                "2" => ["two"],
                "3" => ["three"],
                _ => ["nine"],
            };
            let result = json!({ "recognitionType": "dtmf", "dtmfResult": { "tones": tones } });
            let events = json!([{
                "type": "Microsoft.Communication.RecognizeCompleted",
                "data": { "callConnectionId": "call-1", "recognizeResult": result },
            }]);
            let path = format!("/call/azure-acs-events/{id}/{TOKEN}");
            Webhook::with_json(provider, SECRET, &path, &events)
        }
    }
}

#[tokio::test]
async fn a_key_does_what_its_call_offered_and_nothing_else() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    for provider in [GATEWAY, "Sinch", "Azure Communication Services"] {
        // Only the calls through the gateway offer to resolve what they are about.
        let three = (provider == GATEWAY).then_some("resolve");
        for (key, does) in [
            ("1", Some("acknowledge")),
            ("2", Some("pass on")),
            ("3", three),
            ("9", None),
        ] {
            let call = installation.paged_through(provider, true).await?;
            let report = pressed(provider, call.id, key)?;
            let answer = installation.answers(&report).await?;
            assert_eq!(answer, StatusCode::OK, "{provider}: {key}");
            let asked = std::mem::take(&mut *installation.domain.asked.lock());
            let expected: Vec<_> = does.map(|does| (does, call.page)).into_iter().collect();
            assert_eq!(asked, expected, "{provider}: {key}");
        }
    }
    Ok(())
}

/// The call is over by then, so it is its log that says so.
#[tokio::test]
async fn the_log_of_a_call_says_why_a_key_resolved_nothing() -> TestResult {
    let installation = ou_testkit::or_skip!(Installation::new().await?);
    let why = "You do not have permission to resolve this incident.";
    *installation.domain.refuses.lock() = Some(why);
    let call = installation.paged_through(GATEWAY, true).await?;
    let report = pressed(GATEWAY, call.id, "3")?;
    assert_eq!(installation.answers(&report).await?, StatusCode::OK);
    let says: Option<String> =
        sqlx::query_scalar(r#"SELECT "statusMessage" FROM "CallLog" WHERE "_id" = $1"#)
            .bind(call.id)
            .fetch_one(&installation.pool)
            .await?;
    assert_eq!(
        says,
        Some(format!(
            "Call answered; callee pressed DTMF 3. (SIP 200, DTMF 3) Not resolved: {why}"
        ))
    );
    Ok(())
}
