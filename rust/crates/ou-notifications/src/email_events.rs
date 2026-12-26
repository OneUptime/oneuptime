//! What a mail service says became of the emails it took, read from the events it posts (Node's
//! `EmailEventReader`): the recipient's mail server took one, or refused it for good, or the
//! recipient marked it as spam.
//!
//! Every other event is left out. A bounce that is not for good is one of them: the mail service
//! tries again, or the email arrived and the "bounce" is an out-of-office answer. The signature of
//! an event is checked before.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_delivery_ledger::reason::{self, ReasonSource};
use ou_delivery_ledger::DeliveryProvider;
use serde_json::Value;

use crate::delivery_reports::smtp_reply_code;
use crate::email::normalize_message_id;
use crate::email_log::{
    clip_text, js_length, to_email_status_message, EMAIL_DELIVERY_NOT_TRACKED,
    EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT, MAX_EMAIL_STATUS_MESSAGE_LENGTH,
};
use crate::router::EmailDeliveryEventKind::{self, Bounced, Delivered, Spam};

/// How many events of one post are read: SendGrid posts them in batches.
const MOST_EVENTS: usize = 1_000;

/// The longest answer of a mail server, and the longest address, that is read.
const LONGEST_ANSWER: usize = 1_000;
const LONGEST_ADDRESS: usize = 320;

/// What a mail service says became of an email.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailEvent {
    pub service: DeliveryProvider,
    pub kind: EmailDeliveryEventKind,
    /// The ids that the service knows the email by.
    pub message_ids: Vec<String>,
    /// Who it was for.
    pub recipient: Option<String>,
    /// What the recipient's mail server answered. None for an email that arrived.
    pub answer: Option<String>,
    /// The status that this answer gives: "5.1.1", else "550".
    pub code: Option<String>,
    /// Its reply code alone, by which bounces are counted: "550".
    pub reply_code: Option<String>,
    /// When it happened.
    pub at: Option<DateTime<Utc>>,
}

/// An event as its mail service writes it.
struct Written {
    kind: EmailDeliveryEventKind,
    ids: [Option<String>; 2],
    recipient: Option<String>,
    answer: Option<String>,
    /// Where the service gives the status of the answer by itself.
    codes: [Option<String>; 2],
    at: Option<DateTime<Utc>>,
}

/// The name of a mail service, as a sentence says it.
pub(crate) fn service_name(service: DeliveryProvider) -> &'static str {
    match service {
        DeliveryProvider::SendGrid => "SendGrid",
        DeliveryProvider::Mailgun => "Mailgun",
        DeliveryProvider::Postmark => "Postmark",
        DeliveryProvider::Resend => "Resend",
        DeliveryProvider::AmazonSes => "Amazon SES",
        _ => "The mail service",
    }
}

/// What `service` says in the `body` it posted.
pub(crate) fn read(service: DeliveryProvider, body: &Value) -> Vec<EmailEvent> {
    let written: Vec<Option<Written>> = match service {
        DeliveryProvider::SendGrid => match body {
            Value::Array(events) => events.iter().take(MOST_EVENTS).map(of_sendgrid).collect(),
            event => vec![of_sendgrid(event)],
        },
        DeliveryProvider::Mailgun => vec![of_mailgun(body)],
        DeliveryProvider::Postmark => vec![of_postmark(body)],
        DeliveryProvider::Resend => vec![of_resend(body)],
        DeliveryProvider::AmazonSes => of_amazon_ses(body),
        _ => Vec::new(),
    };
    let written = written.into_iter().flatten();
    written
        .filter_map(|event| EmailEvent::of(service, event))
        .collect()
}

/// The text, or the number, at `place`. None for one that is blank.
fn text(said: &Value, place: &str) -> Option<String> {
    let text = match said.pointer(place)? {
        Value::String(text) => text.trim().to_owned(),
        Value::Number(number) => number.to_string(),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// The time at `place`: written out, or in seconds since 1970.
fn time(said: &Value, place: &str) -> Option<DateTime<Utc>> {
    match said.pointer(place)? {
        Value::String(text) => {
            let at = DateTime::parse_from_rfc3339(text.trim()).ok()?;
            Some(at.with_timezone(&Utc))
        }
        Value::Number(seconds) => {
            DateTime::from_timestamp_millis((seconds.as_f64()? * 1_000.0) as i64)
        }
        _ => None,
    }
}

/// An event of SendGrid's Event Webhook. A bounce that it calls "blocked" is a soft one.
fn of_sendgrid(event: &Value) -> Option<Written> {
    let said = |place: &str| text(event, place);
    let kind = match said("/event")?.as_str() {
        "delivered" => Delivered,
        "bounce" if said("/type").as_deref() != Some("blocked") => Bounced,
        "spamreport" => Spam,
        _ => return None,
    };
    // Up to the first full stop it is the id that SendGrid answered the email with.
    let id = said("/sg_message_id");
    let id = id.and_then(|id| Some(id.split('.').next()?.to_owned()));
    Some(Written {
        kind,
        ids: [id, said("/smtp-id")],
        recipient: said("/email"),
        answer: said("/reason"),
        codes: [said("/status"), None],
        at: time(event, "/timestamp"),
    })
}

/// One of Mailgun's webhooks. It tries again what did not fail for good.
fn of_mailgun(body: &Value) -> Option<Written> {
    let event = body.get("event-data").unwrap_or(body);
    let said = |place: &str| text(event, place);
    let kind = match said("/event")?.as_str() {
        "delivered" => Delivered,
        "failed" if said("/severity").as_deref() == Some("permanent") => Bounced,
        "complained" => Spam,
        _ => return None,
    };
    let answer = said("/delivery-status/message");
    Some(Written {
        kind,
        ids: [said("/message/headers/message-id"), None],
        recipient: said("/recipient"),
        // Without an answer of a mail server's, why Mailgun did not ask one.
        answer: answer
            .or_else(|| said("/delivery-status/description"))
            .or_else(|| said("/reason")),
        codes: [
            said("/delivery-status/enhanced-code"),
            said("/delivery-status/code"),
        ],
        at: time(event, "/timestamp"),
    })
}

/// One of Postmark's webhooks. It calls everything that comes back a bounce, an out-of-office
/// answer too, and says in `TypeCode` which kind that is, not what the mail server answered.
fn of_postmark(body: &Value) -> Option<Written> {
    let said = |place: &str| text(body, place);
    let kind = match (said("/RecordType")?.as_str(), said("/Type").as_deref()) {
        ("Delivery", _) => Delivered,
        ("Bounce", Some("HardBounce" | "BadEmailAddress")) => Bounced,
        ("SpamComplaint", _) => Spam,
        _ => return None,
    };
    Some(Written {
        kind,
        ids: [said("/MessageID"), None],
        recipient: said("/Email").or_else(|| said("/Recipient")),
        answer: said("/Details").or_else(|| said("/Description")),
        codes: [None, None],
        at: time(body, "/BouncedAt").or_else(|| time(body, "/DeliveredAt")),
    })
}

/// One of Resend's webhooks. Of its kinds of bounces only `Permanent` is for good.
fn of_resend(body: &Value) -> Option<Written> {
    let said = |place: &str| text(body, place);
    let kind = match said("/type")?.as_str() {
        "email.delivered" => Delivered,
        "email.bounced" => match said("/data/bounce/type").as_deref() {
            None | Some("Permanent") => Bounced,
            Some(_) => return None,
        },
        "email.complained" => Spam,
        _ => return None,
    };
    let answer = said("/data/bounce/diagnosticCode/0");
    Some(Written {
        kind,
        ids: [said("/data/email_id"), None],
        recipient: said("/data/to/0").or_else(|| said("/data/to")),
        answer: answer.or_else(|| said("/data/bounce/message")),
        codes: [None, None],
        at: time(body, "/created_at"),
    })
}

/// What Amazon SES says in the message that Amazon SNS posts, of one recipient or of several.
fn of_amazon_ses(body: &Value) -> Vec<Option<Written>> {
    let message = body.get("Message").and_then(Value::as_str);
    let message = message.and_then(|message| serde_json::from_str::<Value>(message).ok());
    let message = message.as_ref().unwrap_or(body);
    let said = |place: &str| text(message, place);
    let what = said("/notificationType").or_else(|| said("/eventType"));
    let (kind, recipients, why, at) = match what.as_deref() {
        Some("Delivery") => (
            Delivered,
            "/delivery/recipients",
            None,
            "/delivery/timestamp",
        ),
        Some("Bounce") if said("/bounce/bounceType").as_deref() == Some("Permanent") => (
            Bounced,
            "/bounce/bouncedRecipients",
            said("/bounce/bounceSubType"),
            "/bounce/timestamp",
        ),
        Some("Complaint") => (
            Spam,
            "/complaint/complainedRecipients",
            said("/complaint/complaintFeedbackType"),
            "/complaint/timestamp",
        ),
        _ => return Vec::new(),
    };
    let ids = [
        said("/mail/messageId"),
        said("/mail/commonHeaders/messageId"),
    ];
    let at = time(message, at).or_else(|| time(message, "/mail/timestamp"));
    let about = |recipient: &Value| {
        let of_theirs = |place: &str| text(recipient, place);
        Some(Written {
            kind,
            ids: ids.clone(),
            recipient: of_theirs("/emailAddress").or_else(|| of_theirs("")),
            answer: of_theirs("/diagnosticCode").or_else(|| why.clone()),
            codes: [of_theirs("/status"), None],
            at,
        })
    };
    let recipients = message.pointer(recipients).and_then(Value::as_array);
    match recipients.map(Vec::as_slice) {
        Some(recipients @ [_, ..]) => recipients.iter().take(MOST_EVENTS).map(about).collect(),
        _ => {
            let to = message.pointer("/mail/destination/0");
            vec![about(to.unwrap_or(&Value::Null))]
        }
    }
}

impl EmailEvent {
    /// None for one that names neither its email nor who that was for.
    fn of(service: DeliveryProvider, written: Written) -> Option<Self> {
        let mut message_ids: Vec<String> = Vec::new();
        let ids = written.ids.iter().flatten();
        for id in ids.filter_map(|id| normalize_message_id(id)) {
            if !message_ids.contains(&id) {
                message_ids.push(id);
            }
        }
        let recipient = written.recipient;
        let recipient = recipient.filter(|to| js_length(to) <= LONGEST_ADDRESS);
        if message_ids.is_empty() && recipient.is_none() {
            return None;
        }
        // What a mail server answers to an email that it takes is no news.
        let answer = written.answer.filter(|_| written.kind != Delivered);
        let answer = answer.map(|answer| clip_text(&answer, LONGEST_ANSWER));
        let (code, reply_code) = if written.kind == Bounced {
            let texts = written.codes.iter().chain([&answer]).flatten();
            let texts: Vec<&str> = texts.map(String::as_str).collect();
            let reply_code = texts.iter().find_map(|text| smtp_reply_code(text));
            (status_in(&texts, reply_code), reply_code)
        } else {
            (None, None)
        };
        let [code, reply_code] = [code, reply_code].map(|code| code.map(str::to_owned));
        Some(Self {
            service,
            kind: written.kind,
            message_ids,
            recipient,
            answer,
            code,
            reply_code,
            at: written.at,
        })
    }

    /// Why the email bounced (`EmailEventRecorder.getBounceMessage`), with its code once: "550
    /// 5.1.1 No such user" says "5.1.1" already.
    pub(crate) fn bounce_words(&self) -> String {
        const REFUSED: &str = "The recipient's mail server refused the email for good";
        let answer = self.answer.as_deref().unwrap_or_default();
        let code = self.code.as_deref().unwrap_or_default();
        let said = if answer.contains(code) {
            answer.to_owned()
        } else {
            format!("{code} {answer}")
        };
        match said.trim() {
            "" => format!("{REFUSED}."),
            said => format!("{REFUSED}: {said}"),
        }
    }

    /// What the email's log says after it (`EmailEventRecorder.getStatusMessage`). `before` is
    /// what it said of the send.
    pub(crate) fn log_message(&self, before: &str) -> String {
        let service = service_name(self.service);
        let reported = match self.kind {
            Bounced => return to_email_status_message(&self.bounce_words()),
            Delivered => {
                format!("{service} reported that the recipient's mail server accepted the email.")
            }
            Spam => format!("{service} reported that the recipient marked the email as spam."),
        };
        // Whether the email was delivered is known now.
        let before = before.trim();
        let notes = [
            EMAIL_DELIVERY_NOT_TRACKED,
            EMAIL_DELIVERY_NOT_TRACKED_IN_SHORT,
        ];
        let sent = notes.iter().find_map(|note| before.strip_suffix(note));
        let sent = sent.unwrap_or(before).trim();
        if sent.is_empty() {
            return reported;
        }
        let room = MAX_EMAIL_STATUS_MESSAGE_LENGTH.saturating_sub(js_length(&reported) + 1);
        format!("{} {reported}", clip_text(sent, room))
    }

    /// Why it bounced, as OneUptime Health counts it: "smtp:550".
    pub(crate) fn reason(&self) -> Option<String> {
        let reply_code = self.reply_code.as_deref();
        reply_code.and_then(|code| reason::of(ReasonSource::Smtp, code))
    }

    /// How long after `sent` it happened.
    pub(crate) fn time_since(&self, sent: DateTime<Utc>) -> Duration {
        let at = self.at.unwrap_or_else(Utc::now);
        (at - sent).to_std().unwrap_or_default()
    }
}

/// The status that a mail server's answer gives in `texts` (`EmailEventReader.readCode`): the
/// enhanced one where that says something ("5.1.1"), else its `reply_code` ("550"), else the
/// enhanced one that only says that the email failed ("5.0.0").
fn status_in<'a>(texts: &[&'a str], reply_code: Option<&'a str>) -> Option<&'a str> {
    let numbers = texts.iter().flat_map(|text| {
        let numbers = text.split(|c: char| !c.is_ascii_digit() && c != '.');
        numbers.map(|number| number.trim_end_matches('.'))
    });
    let enhanced: Vec<&str> = numbers.filter(|number| is_enhanced(number)).collect();
    let mut codes = enhanced.iter().copied();
    codes
        .find(|code| !code.ends_with(".0.0"))
        .or(reply_code)
        .or_else(|| enhanced.first().copied())
}

/// Whether `number` is an enhanced status code (RFC 3463).
fn is_enhanced(number: &str) -> bool {
    let mut parts = number.split('.');
    let is_class = matches!(parts.next(), Some("2" | "4" | "5"));
    let rest: Vec<usize> = parts.map(str::len).collect();
    is_class && rest.len() == 2 && rest.iter().all(|length| (1..=3).contains(length))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::email_log::{
        sent_without_images_status_message, EMAIL_SENT_STATUS_MESSAGE,
        EMAIL_SENT_WITHOUT_IMAGES_PREFIX,
    };

    const REFUSED: &str = "550 5.1.1 The email account that you tried to reach does not exist.";

    fn kinds(service: DeliveryProvider, body: &Value) -> Vec<EmailDeliveryEventKind> {
        let events = read(service, body).into_iter();
        events.map(|event| event.kind).collect()
    }

    /// The one bounce that `service` tells of: what it knows the email by, its recipient, the
    /// answer of the mail server and both codes of that.
    fn bounce(service: DeliveryProvider, body: &Value) -> EmailEvent {
        let events = read(service, body);
        assert_eq!(events.len(), 1, "{body}");
        assert_eq!(events[0].kind, Bounced);
        assert_eq!(events[0].recipient.as_deref(), Some("gone@example.com"));
        events[0].clone()
    }

    fn said_of(event: &EmailEvent) -> [Option<&str>; 3] {
        [&event.answer, &event.code, &event.reply_code].map(|said| said.as_deref())
    }

    fn at(written: &str) -> Option<DateTime<Utc>> {
        time(&json!(written), "")
    }

    #[test]
    fn sendgrid_says_which_bounces_are_for_good() {
        let service = DeliveryProvider::SendGrid;
        let posted = json!([
            {
                "event": "bounce", "type": "bounce", "email": "gone@example.com",
                "status": "5.1.1", "reason": REFUSED, "timestamp": 1_733_300_000,
                "sg_message_id": "14c5d75ce93dfd64b469.filter0001.16648.5515E0B88.0",
                "smtp-id": "<14c5d75ce93.dfd.64b469@ismtpd-555>",
            },
            {
                "event": "bounce", "type": "blocked", "email": "full@example.com",
                "reason": "452 4.2.2 Mailbox full", "sg_message_id": "24c5d75ce93dfd64b469.f",
            },
            { "event": "deferred", "email": "later@example.com", "sg_message_id": "id1.f" },
            { "event": "dropped", "email": "later@example.com", "sg_message_id": "id2.f" },
            { "event": "open", "email": "open@example.com", "sg_message_id": "id3.f" },
        ]);
        let gone = bounce(service, &posted);
        assert_eq!(
            gone.message_ids,
            ["14c5d75ce93dfd64b469", "14c5d75ce93.dfd.64b469@ismtpd-555"]
        );
        assert_eq!(said_of(&gone), [Some(REFUSED), Some("5.1.1"), Some("550")]);
        assert_eq!(gone.at, at("2024-12-04T08:13:20Z"));

        let others = json!([
            { "event": "delivered", "email": "a@example.com", "sg_message_id": "id1.f" },
            { "event": "spamreport", "email": "b@example.com", "sg_message_id": "id2.f" },
        ]);
        assert_eq!(kinds(service, &others), [Delivered, Spam]);
        assert_eq!(kinds(service, &others[0]), [Delivered]);
        assert!(kinds(service, &json!("not a list")).is_empty());
        let many = Value::Array(vec![others[0].clone(); MOST_EVENTS + 1]);
        assert_eq!(kinds(service, &many).len(), MOST_EVENTS);
    }

    #[test]
    fn mailgun_tries_a_temporary_failure_again() {
        let service = DeliveryProvider::Mailgun;
        let failed = |severity: &str, status: Value| {
            json!({ "event-data": {
                "event": "failed", "severity": severity, "reason": "bounce",
                "recipient": "gone@example.com", "timestamp": 1_733_300_000.5,
                "message": { "headers": { "message-id": "20250101.fake@mg.example.com" } },
                "delivery-status": status,
            } })
        };
        let status = json!({
            "code": 550, "enhanced-code": "5.1.1", "message": "No such user", "description": null,
        });
        let full = json!({ "code": 452, "message": "4.2.2 Mailbox full" });
        assert!(kinds(service, &failed("temporary", full)).is_empty());
        let gone = bounce(service, &failed("permanent", status));
        assert_eq!(gone.message_ids, ["20250101.fake@mg.example.com"]);
        assert_eq!(
            said_of(&gone),
            [Some("No such user"), Some("5.1.1"), Some("550")]
        );
        assert_eq!(gone.at, at("2024-12-04T08:13:20.500Z"));

        // What Mailgun does not send at all: no mail server answered.
        let held_back = "Not delivering to previously bounced address";
        let status = json!({ "code": 605, "message": "", "description": held_back });
        let gone = bounce(service, &failed("permanent", status));
        assert_eq!(said_of(&gone), [Some(held_back), None, None]);
        let gone = bounce(service, &failed("permanent", json!({})));
        assert_eq!(said_of(&gone), [Some("bounce"), None, None]);

        let other = |event: &str| json!({ "event-data": { "event": event, "recipient": "ada@example.com" } });
        assert_eq!(kinds(service, &other("delivered")), [Delivered]);
        assert_eq!(kinds(service, &other("complained")), [Spam]);
        assert!(kinds(service, &other("opened")).is_empty());
    }

    /// Every kind of bounce that Postmark's documentation names.
    #[test]
    fn postmark_calls_everything_that_comes_back_a_bounce() {
        let service = DeliveryProvider::Postmark;
        let of_kind = |kind: &str| {
            json!({
                "RecordType": "Bounce", "Type": kind, "TypeCode": 1, "ID": 42, "MessageID": "id-1",
                "Description": "The server was unable to deliver your message.",
                "Details": format!("smtp;{REFUSED}"), "Email": "gone@example.com",
                "BouncedAt": "2026-12-05T10:00:00Z",
            })
        };
        for kind in [
            "AddressChange",
            "AutoResponder",
            "Blocked",
            "ChallengeVerification",
            "DMARCPolicy",
            "DnsError",
            "ManuallyDeactivated",
            "OpenRelayTest",
            "SMTPApiError",
            "SoftBounce",
            "SpamNotification",
            "Subscribe",
            "Transient",
            "Unconfirmed",
            "Unknown",
            "Unsubscribe",
            "VirusNotification",
        ] {
            assert!(kinds(service, &of_kind(kind)).is_empty(), "{kind}");
        }
        for kind in ["HardBounce", "BadEmailAddress"] {
            let gone = bounce(service, &of_kind(kind));
            assert_eq!(gone.message_ids, ["id-1"]);
            let answer = format!("smtp;{REFUSED}");
            let codes = [Some("5.1.1"), Some("550")];
            assert_eq!(said_of(&gone), [Some(answer.as_str()), codes[0], codes[1]]);
            assert_eq!(gone.at, at("2026-12-05T10:00:00Z"));
        }
        let mut in_general = of_kind("HardBounce");
        in_general["Details"] = json!(" ");
        let said = "The server was unable to deliver your message.";
        let gone = bounce(service, &in_general);
        assert_eq!(said_of(&gone), [Some(said), None, None]);

        let delivery = json!({
            "RecordType": "Delivery", "MessageID": "id-1", "Recipient": "ada@example.com",
            "Details": "250 OK", "DeliveredAt": "2026-12-05T10:00:00Z",
        });
        let arrived = read(service, &delivery);
        assert_eq!(arrived.len(), 1);
        assert_eq!(arrived[0].kind, Delivered);
        assert_eq!(arrived[0].recipient.as_deref(), Some("ada@example.com"));
        assert_eq!(said_of(&arrived[0]), [None, None, None]);
        assert_eq!(arrived[0].at, at("2026-12-05T10:00:00Z"));
        let spam = json!({ "RecordType": "SpamComplaint", "Email": "ada@example.com" });
        assert_eq!(kinds(service, &spam), [Spam]);
        assert!(kinds(service, &json!({ "RecordType": "Open", "MessageID": "id" })).is_empty());
        assert!(kinds(service, &json!({ "RecordType": "Delivery" })).is_empty());
    }

    #[test]
    fn resend_says_which_bounces_are_for_good() {
        let service = DeliveryProvider::Resend;
        let bounced = |bounce: Value| {
            json!({
                "type": "email.bounced", "created_at": "2026-12-05T10:00:00.250Z",
                "data": { "email_id": "id-1", "to": ["gone@example.com"], "bounce": bounce },
            })
        };
        for kind in ["Transient", "Temporary", "Undetermined"] {
            let body = bounced(json!({ "type": kind, "message": "An out-of-office answer." }));
            assert!(kinds(service, &body).is_empty(), "{kind}");
        }
        let permanent = json!({
            "type": "Permanent", "subType": "General", "message": "The mail server sent a bounce.",
        });
        let gone = bounce(service, &bounced(permanent.clone()));
        assert_eq!(gone.message_ids, ["id-1"]);
        assert_eq!(
            said_of(&gone),
            [Some("The mail server sent a bounce."), None, None]
        );
        assert_eq!(gone.at, at("2026-12-05T10:00:00.250Z"));
        let mut with_the_answer = permanent;
        with_the_answer["diagnosticCode"] = json!([REFUSED]);
        let gone = bounce(service, &bounced(with_the_answer));
        assert_eq!(said_of(&gone), [Some(REFUSED), Some("5.1.1"), Some("550")]);

        let other = |event: &str, to: Value| json!({ "type": event, "data": { "to": to } });
        let delivered = other("email.delivered", json!(["ada@example.com"]));
        assert_eq!(kinds(service, &delivered), [Delivered]);
        let spam = other("email.complained", json!("ada@example.com"));
        assert_eq!(kinds(service, &spam), [Spam]);
        for event in ["email.failed", "email.delivery_delayed", "email.clicked"] {
            let body = other(event, json!(["ada@example.com"]));
            assert!(kinds(service, &body).is_empty(), "{event}");
        }
        assert!(kinds(service, &json!({ "type": "email.bounced", "data": {} })).is_empty());
    }

    #[test]
    fn amazon_ses_says_which_bounces_are_for_good_and_of_whom() {
        let service = DeliveryProvider::AmazonSes;
        let posted = |message: Value| json!({ "Message": message.to_string() });
        let bounced = |kind: &str, sub_type: &str| {
            json!({
                "notificationType": "Bounce",
                "bounce": {
                    "bounceType": kind, "bounceSubType": sub_type,
                    "timestamp": "2026-12-05T10:00:00.000Z",
                    "bouncedRecipients": [{
                        "emailAddress": "gone@example.com", "status": "5.1.1",
                        "diagnosticCode": "smtp; 550 5.1.1 user unknown",
                    }],
                },
                "mail": {
                    "messageId": "0100018f-abc-000000", "destination": ["gone@example.com"],
                    "commonHeaders": { "messageId": "<ours@example.com>" },
                },
            })
        };
        for (kind, sub_type) in [
            ("Transient", "AutoReply"),
            ("Transient", "General"),
            ("Transient", "MailboxFull"),
            ("Undetermined", "Undetermined"),
        ] {
            let body = posted(bounced(kind, sub_type));
            assert!(kinds(service, &body).is_empty(), "{kind} {sub_type}");
        }
        let mut permanent = bounced("Permanent", "General");
        let gone = bounce(service, &posted(permanent.clone()));
        assert_eq!(
            gone.message_ids,
            ["0100018f-abc-000000", "ours@example.com"]
        );
        let answer = Some("smtp; 550 5.1.1 user unknown");
        assert_eq!(said_of(&gone), [answer, Some("5.1.1"), Some("550")]);
        assert_eq!(gone.at, at("2026-12-05T10:00:00Z"));

        // One notification can be about several recipients, and says less of some.
        permanent["bounce"]["bouncedRecipients"] = json!([
            { "emailAddress": "ada@example.com", "status": "5.0.0", "diagnosticCode": "550 No" },
            { "emailAddress": "grace@example.com" },
        ]);
        let both = read(service, &posted(permanent.clone()));
        let of_both: Vec<_> = both
            .iter()
            .map(|event| (event.recipient.as_deref(), said_of(event)))
            .collect();
        let ada = [Some("550 No"), Some("550"), Some("550")];
        assert_eq!(
            of_both,
            [
                (Some("ada@example.com"), ada),
                (Some("grace@example.com"), [Some("General"), None, None]),
            ]
        );
        permanent["bounce"]["bouncedRecipients"] = json!([]);
        let gone = bounce(service, &posted(permanent));
        assert_eq!(said_of(&gone), [Some("General"), None, None]);

        let mail = json!({ "messageId": "id-1", "destination": ["ada@example.com"] });
        let delivery = json!({
            "eventType": "Delivery", "mail": mail,
            "delivery": { "recipients": ["ada@example.com"], "smtpResponse": "250 OK" },
        });
        for body in [posted(delivery.clone()), delivery] {
            let arrived = read(service, &body);
            assert_eq!(arrived.len(), 1);
            assert_eq!(arrived[0].kind, Delivered);
            assert_eq!(arrived[0].recipient.as_deref(), Some("ada@example.com"));
            assert_eq!(said_of(&arrived[0]), [None, None, None]);
        }
        let complaint = json!({
            "notificationType": "Complaint", "mail": mail,
            "complaint": {
                "complaintFeedbackType": "abuse",
                "complainedRecipients": [{ "emailAddress": "ada@example.com" }],
            },
        });
        assert_eq!(kinds(service, &posted(complaint)), [Spam]);
        for other in ["Reject", "DeliveryDelay", "Open"] {
            let body = json!({ "eventType": other, "mail": mail });
            assert!(kinds(service, &posted(body)).is_empty(), "{other}");
        }
        let checked = json!({ "Message": "Successfully validated SNS topic for Amazon SES." });
        assert!(kinds(service, &checked).is_empty());
    }

    #[test]
    fn a_status_is_read_out_of_what_a_mail_server_answered() {
        for (texts, code, reply_code) in [
            (vec![REFUSED], Some("5.1.1"), Some("550")),
            (
                vec!["5.0.0", "500 unknown recipient"],
                Some("500"),
                Some("500"),
            ),
            (vec!["5.0.0", "smtp; 5.7.1 as spam."], Some("5.7.1"), None),
            (
                vec!["smtp;421-4.7.28 Too many."],
                Some("4.7.28"),
                Some("421"),
            ),
            (vec!["5.0.0", "It was refused"], Some("5.0.0"), None),
            (vec!["mail server 10.250.1.2 at port 25"], None, None),
            (vec!["version 5.1.1.2 of mx550.example.com"], None, None),
            (vec![], None, None),
        ] {
            let read = texts.iter().find_map(|text| smtp_reply_code(text));
            assert_eq!(read, reply_code, "{texts:?}");
            assert_eq!(status_in(&texts, read), code, "{texts:?}");
        }
    }

    fn event(kind: EmailDeliveryEventKind, answer: Option<&str>, code: Option<&str>) -> EmailEvent {
        EmailEvent {
            service: DeliveryProvider::SendGrid,
            kind,
            message_ids: vec!["id-1".to_owned()],
            recipient: Some("ada@example.com".to_owned()),
            answer: answer.map(str::to_owned),
            code: code.map(str::to_owned),
            reply_code: None,
            at: None,
        }
    }

    /// Node's cases of `EmailEventsRoute.test.ts`.
    #[test]
    fn the_log_says_what_the_mail_server_answered_with_its_code_once() {
        for (answer, code, said) in [
            (Some(REFUSED), Some("5.1.1"), format!(": {REFUSED}")),
            (
                Some("No such user"),
                Some("5.1.1"),
                ": 5.1.1 No such user".to_owned(),
            ),
            (Some("Mailbox gone"), None, ": Mailbox gone".to_owned()),
            (None, Some("550"), ": 550".to_owned()),
            (Some(" "), None, ".".to_owned()),
            (None, None, ".".to_owned()),
        ] {
            let said = format!("The recipient's mail server refused the email for good{said}");
            let bounced = event(Bounced, answer, code);
            assert_eq!(bounced.log_message(EMAIL_SENT_STATUS_MESSAGE), said);
        }
        let long = format!(
            "550 5.1.1 {}",
            "The mailbox you wrote to is gone. ".repeat(30)
        );
        let said = event(Bounced, Some(&long), Some("5.1.1")).log_message("");
        assert!((498..=500).contains(&js_length(&said)), "{said}");
        assert!(said.ends_with('\u{2026}'), "{said}");
    }

    #[test]
    fn the_log_of_an_email_that_arrived_says_who_reported_it() {
        let arrived = "SendGrid reported that the recipient's mail server accepted the email.";
        let as_spam = "SendGrid reported that the recipient marked the email as spam.";
        let delivered = event(Delivered, None, None).log_message(EMAIL_SENT_STATUS_MESSAGE);
        assert_eq!(delivered, format!("Email sent successfully. {arrived}"));
        let spam = event(Spam, Some("abuse"), None).log_message(&delivered);
        assert_eq!(spam, format!("{delivered} {as_spam}"));
        assert_eq!(event(Delivered, None, None).log_message(" "), arrived);

        // One that went without its images keeps why.
        let refusal = "the image is too large";
        let sent = sent_without_images_status_message(refusal);
        let said = event(Delivered, None, None).log_message(&sent);
        let kept = format!("{EMAIL_SENT_WITHOUT_IMAGES_PREFIX}{refusal}.");
        assert_eq!(said, format!("{kept} {arrived}"));
        let sent = sent_without_images_status_message(&"no ".repeat(200));
        let said = event(Delivered, None, None).log_message(&sent);
        assert!(js_length(&said) <= MAX_EMAIL_STATUS_MESSAGE_LENGTH);
        assert!(said.ends_with(arrived), "{said}");
    }

    #[test]
    fn a_bounce_is_counted_by_its_reply_code_and_when_it_happened() {
        let sent = at("2026-12-05T10:00:00Z").unwrap_or_default();
        let mut bounced = event(Bounced, Some("No such user"), Some("5.1.1"));
        assert_eq!(bounced.reason(), None);
        bounced.reply_code = Some("550".to_owned());
        assert_eq!(bounced.reason().as_deref(), Some("smtp:550"));
        bounced.at = at("2026-12-05T10:01:00Z");
        assert_eq!(bounced.time_since(sent), Duration::from_secs(60));
        bounced.at = at("2026-12-05T09:59:59Z");
        assert_eq!(bounced.time_since(sent), Duration::ZERO);
    }
}
