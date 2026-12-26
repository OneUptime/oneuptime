//! What Twilio reports of an SMS and of a call, on the message's log and on the page it was sent
//! for (#17198, #17303): the status, and why it did not reach its person.

use axum::http::StatusCode;
use sqlx::PgPool;

use crate::provider_reports_pg::{Installation, Paged, SECRET, TOKEN};
use crate::provider_webhooks::Webhook;
use crate::router_support::BoxError;

type TestResult = Result<(), BoxError>;

const MESSAGE: &str = "SM0123";
const CALL: &str = "CA0123456789abcdef0123456789abcdef";
/// What the page says of a message before its provider reports on it (`seed_page`).
const PLACED: &str = "Call placed";

/// Twilio's report of these fields on `message`, to the address that ends in `route`.
fn twilio(message: Paged, route: &str, fields: &[(&'static str, &str)]) -> Result<Webhook, String> {
    let path = format!("/{route}/{}/{TOKEN}", message.id);
    Webhook::by("Twilio", SECRET, &path, fields)
}

/// The same of how an SMS stands.
fn sms(message: Paged, status: &str, code: Option<&str>) -> Result<Webhook, String> {
    let code = code.map(|code| ("ErrorCode", code));
    let fields = [("MessageSid", MESSAGE), ("MessageStatus", status)];
    let fields: Vec<_> = fields.into_iter().chain(code).collect();
    twilio(message, "sms/status-callback", &fields)
}

/// The same of how a call goes.
fn call(message: Paged, status: &str) -> Result<Webhook, String> {
    let fields = [
        ("CallSid", CALL),
        ("CallStatus", status),
        ("CallDuration", "42"),
    ];
    twilio(message, "call/status-callback", &fields)
}

/// The same of who picked it up.
fn answered_by(message: Paged, whom: &str) -> Result<Webhook, String> {
    let fields = [("CallSid", CALL), ("AnsweredBy", whom)];
    twilio(message, "call/amd-callback", &fields)
}

/// A status, and the words with it.
type Said = (String, Option<String>);

fn said(status: &str, words: Option<&str>) -> Said {
    (status.to_owned(), words.map(str::to_owned))
}

async fn row(pool: &PgPool, table: &str, id: uuid::Uuid) -> Result<Said, sqlx::Error> {
    let query = format!(r#"SELECT "status", "statusMessage" FROM "{table}" WHERE "_id" = $1"#);
    let row = sqlx::query_as(sqlx::AssertSqlSafe(query)).bind(id);
    row.fetch_one(pool).await
}

/// What the log of the message says, and its page.
async fn says(
    installation: &Installation,
    logs: &str,
    message: Paged,
) -> Result<[Said; 2], sqlx::Error> {
    let pool = &installation.pool;
    Ok([
        row(pool, logs, message.id).await?,
        row(pool, "UserOnCallLogTimeline", message.page).await?,
    ])
}

/// Each of Twilio's: https://www.twilio.com/docs/messaging/api/message-resource#message-status-values
#[tokio::test]
async fn an_sms_is_logged_as_twilio_says_it_went() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let waits = said("Sent", Some(PLACED));
    for (status, code, log, page) in [
        ("accepted", None, "Sending", None),
        ("scheduled", None, "Sending", None),
        ("queued", None, "Sending", None),
        ("sending", None, "Sending", None),
        ("sent", None, "Sent", None),
        ("delivered", None, "Delivered", Some("Sent")),
        ("partially_delivered", None, "Delivered", Some("Sent")),
        ("undelivered", Some("30003"), "Undelivered", Some("Error")),
        ("failed", Some("30008"), "Failed", Some("Error")),
        ("canceled", None, "Failed", Some("Error")),
    ] {
        let message = installation.paged_through("Twilio", false).await?;
        let report = sms(message, status, code)?;
        assert_eq!(installation.answers(&report).await?, StatusCode::OK);
        let code_said = code.map(|code| format!(" Provider error code: {code}."));
        let words = format!(
            "Delivery status: {log}. Message ID: {MESSAGE}.{}",
            code_said.unwrap_or_default()
        );
        let on_page = page.map_or(waits.clone(), |page| said(page, Some(&words)));
        let expected = [said(log, Some(&words)), on_page];
        let is = says(&installation, "SmsLog", message).await?;
        assert_eq!(is, expected, "{status}");
        let kept: Option<String> =
            sqlx::query_scalar(r#"SELECT "errorCode" FROM "SmsLog" WHERE "_id" = $1"#)
                .bind(message.id)
                .fetch_one(&installation.pool)
                .await?;
        assert_eq!(kept.as_deref(), code, "{status}");
    }

    // They say nothing of an SMS that was sent, or nothing that OneUptime knows.
    let message = installation.paged_through("Twilio", false).await?;
    for status in ["receiving", "received", "read", "held for a while", ""] {
        let report = sms(message, status, None)?;
        assert_eq!(installation.answers(&report).await?, StatusCode::OK);
        let is = says(&installation, "SmsLog", message).await?;
        assert_eq!(is, [said("Sending", None), waits.clone()], "{status}");
    }
    let nothing = twilio(message, "sms/status-callback", &[("MessageSid", MESSAGE)])?;
    assert_eq!(installation.answers(&nothing).await?, StatusCode::OK);
    let is = says(&installation, "SmsLog", message).await?;
    assert_eq!(is, [said("Sending", None), waits]);
    Ok(())
}

#[tokio::test]
async fn a_call_is_logged_and_its_page_told_as_it_ended() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let message = installation.paged_through("Twilio", true).await?;
    for under_way in ["queued", "initiated", "ringing", "in-progress"] {
        let report = call(message, under_way)?;
        assert_eq!(installation.answers(&report).await?, StatusCode::OK);
        let is = says(&installation, "CallLog", message).await?;
        let waits = [said("Calling", None), said("Sent", Some(PLACED))];
        assert_eq!(is, waits, "{under_way}");
    }

    let rang_out = "The call was not answered: it rang out.";
    let voicemail = "The call was not answered: it went to voicemail, and no message was left.";
    let ends = [
        (
            "completed",
            "Success",
            "Sent",
            "The call was answered and lasted 42 seconds.",
        ),
        (
            "busy",
            "Busy",
            "Not Answered",
            "The call was not answered: the line was busy, or the call was declined.",
        ),
        ("no-answer", "Missed Call", "Not Answered", rang_out),
        ("canceled", "Missed Call", "Not Answered", rang_out),
        (
            "failed",
            "Error",
            "Error",
            "The call could not be connected.",
        ),
    ];
    let machines = [
        ("machine_start", "Voicemail", "Not Answered", voicemail),
        ("machine_end_beep", "Voicemail", "Not Answered", voicemail),
        (
            "fax",
            "Missed Call",
            "Not Answered",
            "The call was not answered: a fax machine picked up.",
        ),
    ];
    let ends = ends.map(|end| (false, end)).into_iter();
    let ends = ends.chain(machines.map(|machine| (true, machine)));
    for (is_machine, (reported, log, page, words)) in ends {
        let message = installation.paged_through("Twilio", true).await?;
        let report = if is_machine {
            answered_by(message, reported)?
        } else {
            call(message, reported)?
        };
        let words = format!("Call ID: {CALL}. {words}");
        let expected = [said(log, Some(&words)), said(page, Some(&words))];
        // Twilio sends a report again that it got no answer to.
        for _ in 0..2 {
            assert_eq!(installation.answers(&report).await?, StatusCode::OK);
            let is = says(&installation, "CallLog", message).await?;
            assert_eq!(is, expected, "{reported}");
        }
    }
    Ok(())
}

/// To Twilio a call was completed that voicemail picked up, and its two reports come in either
/// order.
#[tokio::test]
async fn a_call_that_voicemail_took_was_not_answered_whatever_is_reported_first() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let words = format!(
        "Call ID: {CALL}. The call was not answered: it went to voicemail, and no message was left."
    );
    let voicemail = [
        said("Voicemail", Some(&words)),
        said("Not Answered", Some(&words)),
    ];
    for is_completed_first in [false, true] {
        let message = installation.paged_through("Twilio", true).await?;
        let mut reports = [
            answered_by(message, "machine_end_beep")?,
            call(message, "completed")?,
        ];
        if is_completed_first {
            reports.reverse();
        }
        for report in &reports {
            assert_eq!(installation.answers(report).await?, StatusCode::OK);
        }
        let is = says(&installation, "CallLog", message).await?;
        assert_eq!(is, voicemail, "completed first: {is_completed_first}");
    }

    // A person, and one of whom Twilio cannot tell.
    let message = installation.paged_through("Twilio", true).await?;
    for whom in ["human", "unknown", ""] {
        let report = answered_by(message, whom)?;
        assert_eq!(installation.answers(&report).await?, StatusCode::OK);
        let is = says(&installation, "CallLog", message).await?;
        let waits = [said("Calling", None), said("Sent", Some(PLACED))];
        assert_eq!(is, waits, "{whom}");
    }
    Ok(())
}

/// Whoever pressed a key was on the line: nothing that Twilio reports of the call later says that
/// they did not answer.
#[tokio::test]
async fn a_page_somebody_answered_stays_so_whatever_is_reported_of_its_call() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    for pressed in ["Acknowledged", "Passed On"] {
        for reported in ["no-answer", "busy", "failed", "completed", "machine"] {
            let message = installation.paged_through("Twilio", true).await?;
            sqlx::query(
                r#"UPDATE "UserOnCallLogTimeline"
                   SET "status" = $2, "statusMessage" = 'By phone', "isAcknowledged" = $3
                   WHERE "_id" = $1"#,
            )
            .bind(message.page)
            .bind(pressed)
            .bind(pressed == "Acknowledged")
            .execute(&installation.pool)
            .await?;
            let report = if reported == "machine" {
                answered_by(message, "machine_end_beep")?
            } else {
                call(message, reported)?
            };
            assert_eq!(installation.answers(&report).await?, StatusCode::OK);
            let [log, page] = says(&installation, "CallLog", message).await?;
            let which = format!("{pressed}, {reported}");
            assert_eq!(page, said(pressed, Some("By phone")), "{which}");
            if reported == "machine" {
                assert_eq!(log, said("Calling", None), "{which}");
            }
        }
    }
    Ok(())
}
