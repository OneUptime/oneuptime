//! What a mail service says became of the emails it took, read from the events it posts (Node's
//! `EmailEventReader`): the recipient's mail server took one, or refused it for good, the service
//! itself did not send it or stopped trying to, or the recipient marked it as spam.
//!
//! A bounce is what the recipient's mail server refused for good, and nothing else: mail services
//! hold an account to the share of those. Every event that ends nothing is left out: the service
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
use crate::router::EmailDeliveryEventKind::{self, Bounced, Delivered, GivenUp, HeldBack, Spam};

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
    /// What the recipient's mail server answered, or why the service did not send it. None for an
    /// email that arrived.
    pub answer: Option<String>,
    /// The status that this answer gives: "5.1.1", else "550".
    pub code: Option<String>,
    /// Its reply code alone, by which failures are counted: "550".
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

/// Why SendGrid drops an email to an address that is on one of the account's lists: it bounced
/// before, is no address, or does not want the account's emails.
const DROPPED_FOR_THE_ADDRESS: [&str; 4] = [
    "Bounced Address",
    "Invalid",
    "Spam Reporting Address",
    "Unsubscribed Address",
];

/// An event of SendGrid's Event Webhook. A bounce that it calls "blocked" is of the email and not
/// of its address, or of one that it tried for three days. It "drops" what it does not send.
fn of_sendgrid(event: &Value) -> Option<Written> {
    let said = |place: &str| text(event, place);
    let reason = said("/reason");
    let is_for_the_address = || {
        let reason = reason.as_deref().unwrap_or_default();
        let mut listed = DROPPED_FOR_THE_ADDRESS.iter();
        listed.any(|listed| listed.eq_ignore_ascii_case(reason))
    };
    let what = said("/event")?;
    let is_dropped = what == "dropped";
    let kind = match what.as_str() {
        "delivered" => Delivered,
        "bounce" if said("/type").as_deref() == Some("blocked") => GivenUp,
        "bounce" => Bounced,
        "dropped" if is_for_the_address() => HeldBack,
        "dropped" => GivenUp,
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
        answer: reason,
        // One that was dropped has a status too, which is no mail server's.
        codes: [said("/status").filter(|_| !is_dropped), None],
        at: time(event, "/timestamp"),
    })
}

/// What a permanent failure of Mailgun's is. Codes from 600 on are its own: 605 to 607 for an
/// address on its lists, which it also names in the reason ("suppress-bounce"), and 602 for an
/// email that it tried for too long.
fn mailgun_failure(reason: Option<&str>, code: Option<&str>) -> EmailDeliveryEventKind {
    let is_on_a_list = reason.is_some_and(|reason| reason.starts_with("suppress-"))
        || matches!(code, Some("605" | "606" | "607"));
    let is_its_own = code.is_some_and(|code| code.len() == 3 && code.starts_with('6'));
    if is_on_a_list {
        HeldBack
    } else if is_its_own {
        GivenUp
    } else {
        Bounced
    }
}

/// One of Mailgun's webhooks. It tries again what did not fail for good.
fn of_mailgun(body: &Value) -> Option<Written> {
    let event = body.get("event-data").unwrap_or(body);
    let said = |place: &str| text(event, place);
    let kind = match said("/event")?.as_str() {
        "delivered" => Delivered,
        "failed" if said("/severity").as_deref() == Some("permanent") => mailgun_failure(
            said("/reason").as_deref(),
            said("/delivery-status/code").as_deref(),
        ),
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
/// answer too, and says in `TypeCode` which kind that is, not what the mail server answered. It
/// has stopped trying what it calls a soft bounce, and tries again what is "transient".
fn of_postmark(body: &Value) -> Option<Written> {
    let said = |place: &str| text(body, place);
    let kind = match (said("/RecordType")?.as_str(), said("/Type").as_deref()) {
        ("Delivery", _) => Delivered,
        ("Bounce", Some("HardBounce" | "BadEmailAddress")) => Bounced,
        ("Bounce", Some("ManuallyDeactivated")) => HeldBack,
        ("Bounce", Some("SoftBounce" | "Blocked" | "DMARCPolicy" | "SMTPApiError")) => GivenUp,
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

/// Whether Amazon SES names one of the lists of addresses that it does not write to for the
/// account. An email held back by one does not count in its bounce rate; one held back by the list
/// that it keeps for everybody (`Suppressed`) does.
fn is_on_a_list(sub_type: Option<&str>) -> bool {
    matches!(
        sub_type,
        Some(
            "OnAccountSuppressionList"
                | "OnTenantSuppressionList"
                | "EmailValidationSuppressed"
                | "UnsubscribedRecipient"
        )
    )
}

/// What a bounce is by the types that Amazon SES gives it, and Resend, which sends through it.
/// Only `Permanent` is for good. SES tells of the others once it has stopped trying, but gives some
/// out-of-office answers the same type: those come without an answer of a mail server that the
/// email failed. `has_failed` is what that says, if there is one. A bounce that ends nothing is
/// no kind.
fn bounce_kind(
    bounce_type: Option<&str>,
    sub_type: Option<&str>,
    has_failed: Option<bool>,
) -> Option<EmailDeliveryEventKind> {
    if matches!(bounce_type, None | Some("Permanent")) {
        return Some(if is_on_a_list(sub_type) {
            HeldBack
        } else {
            Bounced
        });
    }
    let is_given_up = match sub_type {
        Some("AutoReply") => false,
        Some(
            "MailboxFull"
            | "MessageTooLarge"
            | "ContentRejected"
            | "AttachmentRejected"
            | "CustomTimeoutExceeded",
        ) => has_failed.unwrap_or(true),
        _ => has_failed.unwrap_or(false),
    };
    is_given_up.then_some(GivenUp)
}

/// One of Resend's webhooks.
fn of_resend(body: &Value) -> Option<Written> {
    let said = |place: &str| text(body, place);
    let answer = said("/data/bounce/diagnosticCode/0");
    let kind = match said("/type")?.as_str() {
        "email.delivered" => Delivered,
        "email.bounced" => bounce_kind(
            said("/data/bounce/type").as_deref(),
            said("/data/bounce/subType").as_deref(),
            answer.is_some().then_some(true),
        )?,
        "email.suppressed" => HeldBack,
        "email.failed" => GivenUp,
        "email.complained" => Spam,
        _ => return None,
    };
    Some(Written {
        kind,
        ids: [said("/data/email_id"), None],
        recipient: said("/data/to/0").or_else(|| said("/data/to")),
        answer: answer
            .or_else(|| said("/data/bounce/message"))
            .or_else(|| said("/data/suppressed/message"))
            .or_else(|| said("/data/failed/reason")),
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
    let what = what.unwrap_or_default();
    // What it says of all of them: which kind it is, and why.
    let (recipients, sub_type, why, at) = match what.as_str() {
        "Delivery" => ("/delivery/recipients", None, None, "/delivery/timestamp"),
        "Bounce" => {
            let sub_type = said("/bounce/bounceSubType");
            let why = sub_type.clone();
            let recipients = "/bounce/bouncedRecipients";
            (recipients, sub_type, why, "/bounce/timestamp")
        }
        "Complaint" => {
            let sub_type = said("/complaint/complaintSubType");
            let why = said("/complaint/complaintFeedbackType").or_else(|| sub_type.clone());
            let recipients = "/complaint/complainedRecipients";
            (recipients, sub_type, why, "/complaint/timestamp")
        }
        // It took the email, and then did not send it for what is in it.
        "Reject" => (
            "/mail/destination",
            None,
            said("/reject/reason"),
            "/mail/timestamp",
        ),
        _ => return Vec::new(),
    };
    let bounce_type = said("/bounce/bounceType").unwrap_or_default();
    let kind_of = |action: Option<String>, answer: Option<&String>| match what.as_str() {
        "Delivery" => Some(Delivered),
        "Bounce" => {
            // The answer of a mail server that still tries says "delayed".
            let has_failed = action.map(|action| action.eq_ignore_ascii_case("failed"));
            let has_failed = has_failed.or_else(|| answer.map(|_| true));
            bounce_kind(Some(bounce_type.as_str()), sub_type.as_deref(), has_failed)
        }
        // SES did not send to an address that complained before.
        "Complaint" if is_on_a_list(sub_type.as_deref()) => Some(HeldBack),
        "Complaint" => Some(Spam),
        _ => Some(GivenUp),
    };
    let ids = [
        said("/mail/messageId"),
        said("/mail/commonHeaders/messageId"),
    ];
    let at = time(message, at).or_else(|| time(message, "/mail/timestamp"));
    let about = |recipient: &Value| {
        let of_theirs = |place: &str| text(recipient, place);
        let answer = of_theirs("/diagnosticCode");
        Some(Written {
            kind: kind_of(of_theirs("/action"), answer.as_ref())?,
            ids: ids.clone(),
            recipient: of_theirs("/emailAddress").or_else(|| of_theirs("")),
            answer: answer.or_else(|| why.clone()),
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
        // No mail server was asked about one that was held back.
        let (code, reply_code) = if matches!(written.kind, Bounced | GivenUp) {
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

    /// Why the email did not arrive (`EmailEventRecorder.getBounceMessage`), with its code once:
    /// "550 5.1.1 No such user" says "5.1.1" already.
    pub(crate) fn failure_words(&self) -> String {
        let what = if self.kind == Bounced {
            "The recipient's mail server refused the email for good".to_owned()
        } else {
            format!("{} did not deliver the email", service_name(self.service))
        };
        let answer = self.answer.as_deref().unwrap_or_default();
        let code = self.code.as_deref().unwrap_or_default();
        let said = if answer.contains(code) {
            answer.to_owned()
        } else {
            format!("{code} {answer}")
        };
        match said.trim() {
            "" => format!("{what}."),
            said => format!("{what}: {said}"),
        }
    }

    /// What the email's log says after it (`EmailEventRecorder.getStatusMessage`). `before` is
    /// what it said of the send.
    pub(crate) fn log_message(&self, before: &str) -> String {
        let service = service_name(self.service);
        let reported = match self.kind {
            Bounced | HeldBack | GivenUp => return to_email_status_message(&self.failure_words()),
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

    /// Why it did not arrive, as OneUptime Health counts it: "smtp:550".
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
        only(service, body, Bounced)
    }

    /// The one event that `service` tells of, which is of this kind.
    fn only(service: DeliveryProvider, body: &Value, kind: EmailDeliveryEventKind) -> EmailEvent {
        let events = read(service, body);
        assert_eq!(events.len(), 1, "{body}");
        assert_eq!(events[0].kind, kind, "{body}");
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
                "event": "deferred", "email": "later@example.com", "sg_message_id": "id1.f",
                "response": "400 try again later", "attempt": "5",
            },
            { "event": "processed", "email": "later@example.com", "sg_message_id": "id2.f" },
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

    /// What it drops for the address, and for another reason, and what it stopped trying.
    #[test]
    fn sendgrid_says_what_it_did_not_deliver_itself() {
        let service = DeliveryProvider::SendGrid;
        let of = |event: &str, more: [(&str, &str); 2]| {
            let mut event = json!({
                "event": event, "email": "gone@example.com", "sg_message_id": "id1.f",
            });
            for (key, value) in more {
                event[key] = json!(value);
            }
            json!([event])
        };
        for (reason, kind) in [
            ("Bounced Address", HeldBack),
            ("Unsubscribed Address", HeldBack),
            ("Spam Reporting Address", HeldBack),
            ("Invalid", HeldBack),
            ("Invalid SMTPAPI header", GivenUp),
            ("Recipient List over Package Quota", GivenUp),
        ] {
            let body = of("dropped", [("reason", reason), ("status", "5.0.0")]);
            let dropped = only(service, &body, kind);
            assert_eq!(said_of(&dropped), [Some(reason), None, None]);
        }
        let full = "452 4.2.2 Mailbox full";
        let blocked = of("bounce", [("type", "blocked"), ("reason", full)]);
        let blocked = only(service, &blocked, GivenUp);
        assert_eq!(said_of(&blocked), [Some(full), Some("4.2.2"), Some("452")]);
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

        let gone = bounce(service, &failed("permanent", json!({})));
        assert_eq!(said_of(&gone), [Some("bounce"), None, None]);

        // What Mailgun does not send at all, and what it stopped trying: no mail server refused it.
        for (reason, code, kind, said) in [
            (
                "suppress-bounce",
                605,
                HeldBack,
                "Not delivering to previously bounced address",
            ),
            (
                "generic",
                607,
                HeldBack,
                "Not delivering to unsubscribed address",
            ),
            (
                "suppress-complaint",
                550,
                HeldBack,
                "Not delivering to a user who marked your messages as spam",
            ),
            ("old", 602, GivenUp, "Too old"),
        ] {
            let status = json!({ "code": code, "message": "", "description": said });
            let mut body = failed("permanent", status);
            body["event-data"]["reason"] = json!(reason);
            let not_sent = only(service, &body, kind);
            assert_eq!(said_of(&not_sent), [Some(said), None, None], "{reason}");
        }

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
            "ChallengeVerification",
            "DnsError",
            "InboundError",
            "OpenRelayTest",
            "SpamNotification",
            "Subscribe",
            "TemplateRenderingFailed",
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
        // What it does not send, or stopped trying to: no bounce.
        for (kind, ended) in [
            ("ManuallyDeactivated", HeldBack),
            ("SoftBounce", GivenUp),
            ("Blocked", GivenUp),
            ("DMARCPolicy", GivenUp),
            ("SMTPApiError", GivenUp),
        ] {
            let mut body = of_kind(kind);
            body["Details"] = json!("smtp;452 4.2.2 Mailbox full");
            let codes = if ended == GivenUp {
                [Some("4.2.2"), Some("452")]
            } else {
                [None, None]
            };
            let said = Some("smtp;452 4.2.2 Mailbox full");
            let not_sent = only(service, &body, ended);
            assert_eq!(said_of(&not_sent), [said, codes[0], codes[1]], "{kind}");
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
        for (kind, sub_type, answer, ended) in [
            ("Transient", "MailboxFull", None, GivenUp),
            ("Transient", "General", Some("452 4.2.2 Full"), GivenUp),
            ("Permanent", "OnAccountSuppressionList", None, HeldBack),
            ("Permanent", "Suppressed", None, Bounced),
        ] {
            let mut told = json!({ "type": kind, "subType": sub_type, "message": "It said so." });
            if let Some(answer) = answer {
                told["diagnosticCode"] = json!([answer]);
            }
            let not_sent = only(service, &bounced(told), ended);
            let said = answer.unwrap_or("It said so.");
            assert_eq!(not_sent.answer.as_deref(), Some(said), "{kind} {sub_type}");
        }
        let not_sent = |event: &str, more: Value| {
            let mut data = json!({ "email_id": "id-1", "to": ["gone@example.com"] });
            data[event] = more;
            json!({ "type": format!("email.{event}"), "data": data })
        };
        let failed = not_sent("failed", json!({ "reason": "reached_daily_quota" }));
        let failed = only(service, &failed, GivenUp);
        assert_eq!(said_of(&failed), [Some("reached_daily_quota"), None, None]);
        let why = "The address is on the account's suppression list.";
        let suppressed = json!({ "message": why, "type": "OnAccountSuppressionList" });
        let suppressed = only(service, &not_sent("suppressed", suppressed), HeldBack);
        assert_eq!(said_of(&suppressed), [Some(why), None, None]);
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
        for event in ["email.delivery_delayed", "email.sent", "email.clicked"] {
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
        // An out-of-office answer, and one of a mail server that still tries.
        let without_an_answer = json!([{ "emailAddress": "gone@example.com" }]);
        for (kind, sub_type, action) in [
            ("Transient", "AutoReply", None),
            ("Transient", "General", None),
            ("Undetermined", "Undetermined", None),
            ("Transient", "General", Some("delayed")),
            ("Transient", "MailboxFull", Some("delayed")),
        ] {
            let mut told = bounced(kind, sub_type);
            match action {
                Some(action) => told["bounce"]["bouncedRecipients"][0]["action"] = json!(action),
                None => told["bounce"]["bouncedRecipients"] = without_an_answer.clone(),
            }
            assert!(
                kinds(service, &posted(told)).is_empty(),
                "{kind} {sub_type}"
            );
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

        // What it stopped trying, and what it did not send, which is none of its bounces.
        for (kind, sub_type, action, ended) in [
            ("Transient", "General", Some("failed"), GivenUp),
            ("Transient", "ContentRejected", None, GivenUp),
            ("Undetermined", "Undetermined", Some("failed"), GivenUp),
            (
                "Permanent",
                "OnAccountSuppressionList",
                Some("failed"),
                HeldBack,
            ),
            ("Permanent", "UnsubscribedRecipient", None, HeldBack),
            ("Permanent", "Suppressed", Some("failed"), Bounced),
        ] {
            let mut told = bounced(kind, sub_type);
            if let Some(action) = action {
                told["bounce"]["bouncedRecipients"][0]["action"] = json!(action);
            }
            let not_sent = only(service, &posted(told), ended);
            let codes = if ended == HeldBack {
                [None, None]
            } else {
                [Some("5.1.1"), Some("550")]
            };
            assert_eq!(
                said_of(&not_sent),
                [answer, codes[0], codes[1]],
                "{sub_type}"
            );
        }
        let mut full = bounced("Transient", "MailboxFull");
        full["bounce"]["bouncedRecipients"] = without_an_answer;
        let full = only(service, &posted(full), GivenUp);
        assert_eq!(said_of(&full), [Some("MailboxFull"), None, None]);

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
        assert_eq!(kinds(service, &posted(complaint.clone())), [Spam]);
        let mut held_back = complaint;
        held_back["complaint"]["complaintSubType"] = json!("OnAccountSuppressionList");
        assert_eq!(kinds(service, &posted(held_back)), [HeldBack]);
        let rejected = json!({
            "eventType": "Reject", "reject": { "reason": "Bad content" },
            "mail": {
                "messageId": "id-1", "destination": ["gone@example.com"],
                "timestamp": "2026-12-05T10:00:00.000Z",
            },
        });
        let rejected = only(service, &posted(rejected), GivenUp);
        assert_eq!(said_of(&rejected), [Some("Bad content"), None, None]);
        assert_eq!(rejected.at, at("2026-12-05T10:00:00Z"));
        for other in ["DeliveryDelay", "Send", "Open"] {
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
    fn the_log_of_an_email_its_mail_service_did_not_deliver_says_why() {
        for (kind, answer, code, said) in [
            (HeldBack, Some("Bounced Address"), None, ": Bounced Address"),
            (
                GivenUp,
                Some("452 4.2.2 Mailbox full"),
                Some("4.2.2"),
                ": 452 4.2.2 Mailbox full",
            ),
            (GivenUp, None, None, "."),
        ] {
            let not_sent = event(kind, answer, code);
            let said = format!("SendGrid did not deliver the email{said}");
            assert_eq!(not_sent.log_message(EMAIL_SENT_STATUS_MESSAGE), said);
        }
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
