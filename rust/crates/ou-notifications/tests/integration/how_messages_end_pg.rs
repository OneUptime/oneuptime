//! What Twilio reports of an SMS and of a call, on the message's log and on the page it was sent
//! for (#17198, #17303): the status, and why it did not reach its person. And what voicemail that
//! answers a call is left (#17417).

use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::json;
use sqlx::PgPool;

use crate::provider_reports_pg::{Installation, Paged, SECRET, TOKEN};
use crate::provider_webhooks::Webhook;
use crate::router_support::BoxError;
use crate::support::{Answer, FakeServer};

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

/// Twilio's report that voicemail answered a call of the server's account and that its greeting is
/// over: with a beep, or without.
fn greeted(message: Paged, how: &str) -> Result<Webhook, String> {
    let fields = [
        ("AccountSid", "AC1"),
        ("CallSid", CALL),
        ("AnsweredBy", how),
    ];
    twilio(message, "call/amd-callback", &fields)
}

fn call_goes_on() -> Answer {
    Answer::json(200, &json!({ "sid": CALL, "status": "in-progress" }))
}

fn call_is_over() -> Answer {
    let why = "Call is not in-progress. Cannot redirect.";
    Answer::json(
        400,
        &json!({ "code": 21220, "message": why, "status": 400 }),
    )
}

/// What a call says to voicemail, and by which voice, kept as it was placed.
async fn keeps_for_voicemail(pool: &PgPool, call: Paged, voice: Option<&str>) -> TestResult {
    let kept = json!({ "voicemailMessage": "Checkout is down.", "voicemailVoice": voice });
    sqlx::query(r#"UPDATE "CallLog" SET "callData" = $2 WHERE "_id" = $1"#)
        .bind(call.id)
        .bind(kept)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn voicemail_is_left_a_short_message_and_the_log_and_the_page_say_so() -> TestResult {
    let its_words = |ending: &str| {
        format!("Call ID: {CALL}. The call was not answered: it went to voicemail, {ending}")
    };
    for (answer, ending) in [
        (call_goes_on(), "and a message was left."),
        (call_is_over(), "and no message was left."),
    ] {
        let api = FakeServer::start(vec![answer]).await?;
        let Some(installation) = Installation::asking_twilio_at(Some(&api.base)).await? else {
            return Ok(());
        };
        let words = its_words(ending);
        let expected = [
            said("Voicemail", Some(&words)),
            said("Not Answered", Some(&words)),
        ];
        for (how, voice, spoken) in [
            (
                "machine_end_beep",
                Some("Polly.Joanna-Neural"),
                r#"<Say voice="Polly.Joanna-Neural" language="en-US">Checkout is down.</Say>"#,
            ),
            // The voice of the Twilio account.
            ("machine_end_silence", None, "<Say>Checkout is down.</Say>"),
            ("machine_end_other", None, "<Say>Checkout is down.</Say>"),
        ] {
            let message = installation.paged_through("Twilio", true).await?;
            keeps_for_voicemail(&installation.pool, message, voice).await?;
            let asked = api.hits();
            // Twilio sends a report again that it got no answer to.
            for _ in 0..2 {
                let report = greeted(message, how)?;
                assert_eq!(installation.answers(&report).await?, StatusCode::OK);
                let is = says(&installation, "CallLog", message).await?;
                assert_eq!(is, expected, "{how}");
            }
            assert_eq!(api.hits(), asked + 1, "{how}: one message");
            let request = api.request(asked)?;
            let path = format!("/2010-04-01/Accounts/AC1/Calls/{CALL}.json");
            assert_eq!(
                (request.method.as_str(), request.path.as_str()),
                ("POST", &*path)
            );
            let account = format!("Basic {}", STANDARD.encode(format!("AC1:{SECRET}")));
            assert_eq!(request.header("authorization"), account);
            let twiml = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?><Response>{spoken}<Hangup/></Response>"#
            );
            assert_eq!(request.form(), [("Twiml".to_owned(), twiml)], "{how}");
        }

        // Its greeting still speaks, so nothing is said to it.
        let message = installation.paged_through("Twilio", true).await?;
        let asked = api.hits();
        let report = greeted(message, "machine_start")?;
        assert_eq!(installation.answers(&report).await?, StatusCode::OK);
        let words = its_words("and no message was left.");
        let nothing_left = [
            said("Voicemail", Some(&words)),
            said("Not Answered", Some(&words)),
        ];
        let is = says(&installation, "CallLog", message).await?;
        assert_eq!(is, nothing_left);
        assert_eq!(api.hits(), asked);
    }
    Ok(())
}

/// A call keeps no words that say something secret, and one that an older server placed none.
#[tokio::test]
async fn voicemail_hears_who_called_when_the_words_are_not_known() -> TestResult {
    let api = FakeServer::start(vec![call_goes_on()]).await?;
    let Some(installation) = Installation::asking_twilio_at(Some(&api.base)).await? else {
        return Ok(());
    };
    let message = installation.paged_through("Twilio", true).await?;
    let report = greeted(message, "machine_end_beep")?;
    assert_eq!(installation.answers(&report).await?, StatusCode::OK);
    let twiml = api.request(0)?.form_field("Twiml");
    // The name as a voice says it.
    let who = "This is a call from One Uptime about an on-call page. Open One Uptime to respond.";
    assert!(twiml.contains(who), "{twiml}");
    Ok(())
}

/// Whether a message was left is never said wrongly: when it could not be written, the report
/// that comes again says only what is known.
#[tokio::test]
async fn voicemail_is_left_one_message_while_the_database_fails() -> TestResult {
    let api = FakeServer::start(vec![call_goes_on()]).await?;
    let Some(installation) = Installation::asking_twilio_at(Some(&api.base)).await? else {
        return Ok(());
    };
    let message = installation.paged_through("Twilio", true).await?;
    let report = greeted(message, "machine_end_beep")?;
    let fails = StatusCode::INTERNAL_SERVER_ERROR;

    installation.cannot_write("CallLog").await?;
    assert_eq!(installation.answers(&report).await?, fails);
    installation.writes_again("CallLog").await?;
    assert_eq!(
        api.hits(),
        0,
        "nothing is said before the log can be written"
    );

    installation
        .run(
            r#"CREATE TRIGGER failing BEFORE UPDATE ON "CallLog" FOR EACH ROW
               WHEN (NEW."statusMessage" LIKE '%message was left.')
               EXECUTE FUNCTION fail_for_a_moment()"#,
        )
        .await?;
    assert_eq!(installation.answers(&report).await?, fails);
    installation.writes_again("CallLog").await?;
    assert_eq!(api.hits(), 1);

    assert_eq!(installation.answers(&report).await?, StatusCode::OK);
    let words = format!("Call ID: {CALL}. The call was not answered: it went to voicemail.");
    let is = says(&installation, "CallLog", message).await?;
    let expected = [
        said("Voicemail", Some(&words)),
        said("Not Answered", Some(&words)),
    ];
    assert_eq!(is, expected);
    assert_eq!(api.hits(), 1, "one message");
    Ok(())
}

/// The other providers find out about voicemail too, and say so while the call goes on or after
/// it was answered.
#[tokio::test]
async fn whichever_provider_says_that_voicemail_answered_is_believed() -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };
    let words = "The call was not answered: it went to voicemail.";
    let voicemail = [
        said("Voicemail", Some(words)),
        said("Not Answered", Some(words)),
    ];
    for (provider, route, completed, machine) in [
        (
            "Telnyx",
            "call/telnyx-status-callback",
            ("CallStatus", "completed"),
            ("AnsweredBy", "machine_end_beep"),
        ),
        (
            "Vonage",
            "call/vonage-status-callback",
            ("status", "completed"),
            ("status", "machine"),
        ),
        (
            "Plivo",
            "call/plivo-status-callback",
            ("CallStatus", "completed"),
            ("Machine", "true"),
        ),
        (
            "Gateway",
            "call-and-sms-gateway/status-callback/call",
            ("status", "completed"),
            ("status", "voicemail"),
        ),
    ] {
        for is_completed_first in [false, true] {
            let message = installation.paged_through(provider, true).await?;
            let path = format!("/{route}/{}/{TOKEN}", message.id);
            let mut reports = [machine, completed];
            if is_completed_first {
                reports.reverse();
            }
            for report in reports {
                let report = Webhook::by(provider, SECRET, &path, &[report])?;
                assert_eq!(installation.answers(&report).await?, StatusCode::OK);
            }
            let is = says(&installation, "CallLog", message).await?;
            let what = format!("{provider}, completed first: {is_completed_first}");
            assert_eq!(is, voicemail, "{what}");
        }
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

/// #21689: delivery reports from Plivo, Vonage, Sinch, AWS End User Messaging, and Azure ACS
/// keep their provider status, error code, and carrier description in both `SmsLog` and the
/// on-call log timeline instead of losing them to a bare `"Delivery status: Undelivered."`.
#[tokio::test]
async fn alternative_sms_provider_delivery_reports_keep_reason_and_error_code_in_logs_and_page(
) -> TestResult {
    let Some(installation) = Installation::new().await? else {
        return Ok(());
    };

    // 1. Plivo: Status=undelivered, ErrorCode=300
    let plivo_msg = installation.paged_through("Plivo", false).await?;
    let plivo_path = format!("/sms/plivo-status-callback/{}/{TOKEN}", plivo_msg.id);
    let plivo_hook = Webhook::by(
        "Plivo",
        SECRET,
        &plivo_path,
        &[("Status", "undelivered"), ("ErrorCode", "300")],
    )?;
    assert_eq!(installation.answers(&plivo_hook).await?, StatusCode::OK);
    let expected_plivo = "Plivo reported SMS status: undelivered (code 300).";
    assert_eq!(
        says(&installation, "SmsLog", plivo_msg).await?,
        [
            said("Undelivered", Some(expected_plivo)),
            said("Error", Some(expected_plivo)),
        ]
    );
    let plivo_code: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorCode" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(plivo_msg.id)
            .fetch_one(&installation.pool)
            .await?;
    assert_eq!(plivo_code.as_deref(), Some("300"));

    // 2. Vonage: status=rejected, err-code=7
    let vonage_msg = installation.paged_through("Vonage", false).await?;
    let vonage_path = format!("/sms/vonage-status-callback/{}/{TOKEN}", vonage_msg.id);
    let vonage_hook = Webhook::by(
        "Vonage",
        SECRET,
        &vonage_path,
        &[("status", "rejected"), ("err-code", "7")],
    )?;
    assert_eq!(installation.answers(&vonage_hook).await?, StatusCode::OK);
    let expected_vonage = "Vonage reported SMS status: rejected (code 7).";
    assert_eq!(
        says(&installation, "SmsLog", vonage_msg).await?,
        [
            said("Undelivered", Some(expected_vonage)),
            said("Error", Some(expected_vonage)),
        ]
    );
    let vonage_code: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorCode" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(vonage_msg.id)
            .fetch_one(&installation.pool)
            .await?;
    assert_eq!(vonage_code.as_deref(), Some("7"));

    // 3. Sinch: status=Failed, code=406 (numeric JSON)
    let sinch_msg = installation.paged_through("Sinch", false).await?;
    let sinch_path = format!("/sms/sinch-status-callback/{}/{TOKEN}", sinch_msg.id);
    let sinch_hook = Webhook::with_json(
        "",
        SECRET,
        &sinch_path,
        &json!({ "status": "Failed", "code": 406 }),
    )?;
    assert_eq!(installation.answers(&sinch_hook).await?, StatusCode::OK);
    let expected_sinch = "Sinch reported SMS status: Failed (code 406).";
    assert_eq!(
        says(&installation, "SmsLog", sinch_msg).await?,
        [
            said("Failed", Some(expected_sinch)),
            said("Error", Some(expected_sinch)),
        ]
    );
    let sinch_code: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorCode" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(sinch_msg.id)
            .fetch_one(&installation.pool)
            .await?;
    assert_eq!(sinch_code.as_deref(), Some("406"));

    // 4. AWS End User Messaging: TEXT_CARRIER_BLOCKED with messageStatusDescription
    let aws_msg = installation
        .paged_through("AWS End User Messaging", false)
        .await?;
    let aws_event = json!({
        "eventType": "TEXT_CARRIER_BLOCKED",
        "originationMessageId": format!("sent-{}", aws_msg.id),
        "messageStatusDescription": "Blocked as spam by phone carrier",
    });
    let aws_hook = Webhook::with_json(
        "AWS End User Messaging",
        SECRET,
        &format!("/sms/aws-status-callback/{SECRET}"),
        &json!({ "Type": "Notification", "Message": aws_event.to_string() }),
    )?;
    assert_eq!(installation.answers(&aws_hook).await?, StatusCode::OK);
    let expected_aws =
        "AWS End User Messaging: TEXT_CARRIER_BLOCKED (Blocked as spam by phone carrier).";
    assert_eq!(
        says(&installation, "SmsLog", aws_msg).await?,
        [
            said("Undelivered", Some(expected_aws)),
            said("Error", Some(expected_aws)),
        ]
    );
    let aws_code: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorCode" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(aws_msg.id)
            .fetch_one(&installation.pool)
            .await?;
    assert_eq!(aws_code.as_deref(), Some("TEXT_CARRIER_BLOCKED"));

    // 5. Azure ACS: Failed with deliveryStatusDetails
    let azure_msg = installation
        .paged_through("Azure Communication Services", false)
        .await?;
    let azure_hook = Webhook::with_json(
        "Azure Communication Services",
        SECRET,
        &format!("/sms/azure-acs-events/{SECRET}"),
        &json!([{
            "eventType": "Microsoft.Communication.SMSDeliveryReportReceived",
            "data": {
                "messageId": format!("sent-{}", azure_msg.id),
                "deliveryStatus": "Failed",
                "deliveryStatusDetails": "Carrier rejected message",
            }
        }]),
    )?;
    assert_eq!(installation.answers(&azure_hook).await?, StatusCode::OK);
    let expected_azure = "Azure ACS reported SMS status: Failed (Carrier rejected message).";
    assert_eq!(
        says(&installation, "SmsLog", azure_msg).await?,
        [
            said("Failed", Some(expected_azure)),
            said("Error", Some(expected_azure)),
        ]
    );
    let azure_code: Option<String> =
        sqlx::query_scalar(r#"SELECT "errorCode" FROM "SmsLog" WHERE "_id" = $1"#)
            .bind(azure_msg.id)
            .fetch_one(&installation.pool)
            .await?;
    assert_eq!(azure_code.as_deref(), Some("Failed"));

    Ok(())
}
