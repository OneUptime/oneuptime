//! What the providers report of a message of the server's own after they took it, read for whether
//! the channel's messages arrive (Node's `ServerDeliveryReports`, #12936): whose fault a failure
//! is, by the provider's code, and why, in words. Every admin of the server reads those, so they
//! name no number and no message.

use std::collections::BTreeMap;

use ou_delivery_ledger::reason::WHATSAPP_CODE_MEANINGS;
use ou_delivery_ledger::DeliveryProvider;
use serde_json::{json, Value};

use crate::delivery_health::{calling_code, DeliveryFailureKind, ServerDeliveryReport};
use crate::messaging_push::WhatsAppDeliveryStatus;
use crate::router::EmailDeliveryEventKind;
use crate::sending_entry::digits_of_number;
use crate::sending_health::ServerSendingChannel;
use crate::twilio_errors::{
    delivery_failure_kind, describe_twilio_code, is_refused_by_carriers_there, read_twilio_code,
    without_phone_numbers,
};

/// The digits of a number that is written out in full; a short code has fewer.
const FEWEST_DIGITS: usize = 7;

/// How an SMS or a call ended, as its provider says.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PhoneReport<'a> {
    pub(crate) provider: DeliveryProvider,
    /// The number it was sent from, or the name in its place.
    pub(crate) from: Option<&'a str>,
    pub(crate) to: Option<&'a str>,
    pub(crate) error_code: Option<&'a str>,
    /// What went wrong, in the words of a provider that gives any.
    pub(crate) said: Option<&'a str>,
}

impl PhoneReport<'_> {
    /// What it says of the server's SMS.
    pub(crate) fn of_sms(&self, is_delivered: bool) -> ServerDeliveryReport {
        let channel = ServerSendingChannel::Sms;
        let recipient = in_one_way(self.to);
        let country = recipient.as_deref().and_then(calling_code);
        let report = if is_delivered {
            ServerDeliveryReport {
                destination: country,
                ..ServerDeliveryReport::delivered(channel)
            }
        } else {
            let code = self.twilio_code();
            // Only a refusal of the carriers there is kept with the country: one of the number or
            // the account is every SMS's.
            let is_theirs = is_refused_by_carriers_there(code.as_deref());
            ServerDeliveryReport {
                destination: country.filter(|_| is_theirs),
                ..self.failure(channel, code.as_deref(), "The SMS was not delivered")
            }
        };
        ServerDeliveryReport {
            path: in_one_way(self.from),
            recipient,
            ..report
        }
    }

    /// What it says of the server's calls. One that nobody picked up reached the phone all the
    /// same.
    pub(crate) fn of_call(&self, is_connected: bool) -> ServerDeliveryReport {
        let channel = ServerSendingChannel::Call;
        let report = if is_connected {
            ServerDeliveryReport::delivered(channel)
        } else {
            let code = self.twilio_code();
            self.failure(channel, code.as_deref(), "The call could not be connected")
        };
        ServerDeliveryReport {
            path: in_one_way(self.from),
            recipient: in_one_way(self.to),
            ..report
        }
    }

    /// Another provider's codes are not Twilio's, also where they look like them.
    fn twilio_code(&self) -> Option<String> {
        let code = self
            .error_code
            .filter(|_| self.provider == DeliveryProvider::Twilio)?;
        read_twilio_code(Some(&json!(code)))
    }

    fn failure(
        &self,
        channel: ServerSendingChannel,
        twilio_code: Option<&str>,
        what: &str,
    ) -> ServerDeliveryReport {
        let why = match twilio_code {
            Some(code) => describe_twilio_code(Some(&json!(code)), ""),
            None if self.provider == DeliveryProvider::Twilio => {
                format!("{what}, and Twilio gave no error code.")
            }
            None => self.in_its_words(what),
        };
        ServerDeliveryReport::not_delivered(channel, delivery_failure_kind(twilio_code), why)
    }

    fn in_its_words(&self, what: &str) -> String {
        let said = without_phone_numbers(self.said.unwrap_or_default().trim());
        let code = self.error_code.map(str::trim);
        let code = code.filter(|code| !code.is_empty() && !said.contains(code));
        match (said.is_empty(), code) {
            (true, None) => format!("{what}."),
            (true, Some(code)) => format!("{what} (error {code})."),
            (false, None) => said,
            (false, Some(code)) => format!("{said} (error {code})"),
        }
    }
}

/// A number however it is `written`, so that the number a provider reports is the one its log
/// names: with a `+` and without what stands between its digits. A sender's name and a short code
/// stay as they are.
fn in_one_way(written: Option<&str>) -> Option<String> {
    let written = written?.trim();
    let digits = digits_of_number(written).filter(|digits| digits.len() >= FEWEST_DIGITS);
    match digits {
        Some(digits) => Some(format!("+{digits}")),
        None => (!written.is_empty()).then(|| written.to_owned()),
    }
}

/// What `report`, Meta's of a WhatsApp message that is `status` now, says of the server's WhatsApp.
/// None while the message is on its way.
pub(crate) fn whatsapp_report(
    status: WhatsAppDeliveryStatus,
    report: &Value,
) -> Option<ServerDeliveryReport> {
    let channel = ServerSendingChannel::WhatsApp;
    let said = match status {
        WhatsAppDeliveryStatus::Sent => return None,
        WhatsAppDeliveryStatus::Delivered | WhatsAppDeliveryStatus::Read => {
            ServerDeliveryReport::delivered(channel)
        }
        WhatsAppDeliveryStatus::Failed => {
            let code = report.pointer("/errors/0/code").and_then(meta_code);
            let words = |place| report.pointer(place).and_then(Value::as_str).map(str::trim);
            let words = [words("/errors/0/title"), words("/errors/0/message")];
            let words = words.into_iter().flatten().find(|words| !words.is_empty());
            let words = match words {
                Some(words) => without_phone_numbers(words),
                None => "Meta could not deliver the WhatsApp message.".to_owned(),
            };
            let kind = meta_failure_kind(code.as_deref());
            ServerDeliveryReport::not_delivered(channel, kind, meta_words(code, words))
        }
    };
    let recipient = report.get("recipient_id").and_then(Value::as_str);
    Some(ServerDeliveryReport {
        recipient: in_one_way(recipient),
        ..said
    })
}

/// Meta's code (`readWhatsAppCode`): a number, or its digits.
fn meta_code(code: &Value) -> Option<String> {
    let code = match code {
        Value::Number(number) => number.as_u64()?.to_string(),
        Value::String(text) => text.trim().to_owned(),
        _ => return None,
    };
    let is_one = (1..=7).contains(&code.len())
        && code != "0"
        && code.bytes().all(|digit| digit.is_ascii_digit());
    is_one.then_some(code)
}

/// Whose fault it is that a message Meta took did not arrive
/// (`WhatsAppSendFailure.getDeliveryKind`).
fn meta_failure_kind(code: Option<&str>) -> DeliveryFailureKind {
    match code {
        // It does not use WhatsApp, or has not written for a day.
        Some("131026" | "131047") => DeliveryFailureKind::Recipient,
        // The access token is refused, or the account is blocked, locked, or not paid for.
        Some("190" | "368" | "131031" | "131042") => DeliveryFailureKind::Account,
        // Meta asks for fewer messages.
        Some("130429" | "131056") => DeliveryFailureKind::Sender,
        _ => DeliveryFailureKind::Unclear,
    }
}

/// What a code of Meta's means where OneUptime has words for it, else Meta's `words` with it
/// (`WhatsAppSendFailure.describe`).
fn meta_words(code: Option<String>, words: String) -> String {
    let Some(code) = code else {
        return words;
    };
    let mut known = WHATSAPP_CODE_MEANINGS.iter();
    match known.find(|(known, _)| *known == code) {
        Some((_, meaning)) => format!("Meta error {code}: {meaning}"),
        None => format!("{words} (Meta error {code})"),
    }
}

/// What an event of the mail service says of the server's email (`EmailEventRecorder`): a bounce is
/// its recipient's, with what their mail server answered. None for an email marked as spam, which
/// arrived.
pub(crate) fn email_report(
    kind: EmailDeliveryEventKind,
    recipient: Option<&str>,
    detail: Option<&str>,
    code: Option<&str>,
) -> Option<ServerDeliveryReport> {
    let channel = ServerSendingChannel::Email;
    let said = match kind {
        EmailDeliveryEventKind::Delivered => ServerDeliveryReport::delivered(channel),
        EmailDeliveryEventKind::Bounced => ServerDeliveryReport::not_delivered(
            channel,
            DeliveryFailureKind::Recipient,
            bounce_words(detail, code),
        ),
        EmailDeliveryEventKind::Spam => return None,
    };
    let recipient = recipient.map(str::trim).filter(|to| !to.is_empty());
    Some(ServerDeliveryReport {
        recipient: recipient.map(str::to_owned),
        ..said
    })
}

/// Why an email bounced (`EmailEventRecorder.getBounceMessage`), with its code once: "550 5.1.1 No
/// such user" says "5.1.1" already.
fn bounce_words(detail: Option<&str>, code: Option<&str>) -> String {
    const REFUSED: &str = "The recipient's mail server refused the email for good";
    let (detail, code) = (detail.unwrap_or_default(), code.unwrap_or_default());
    let said = if detail.contains(code) {
        detail.trim().to_owned()
    } else {
        format!("{} {}", code.trim(), detail.trim())
    };
    match said.trim() {
        "" => format!("{REFUSED}."),
        said => format!("{REFUSED}: {said}"),
    }
}

/// What Expo answers when Apple or Google refuse the push credentials
/// (`EXPO_PUSH_CREDENTIALS_CODES`): no push of the app reaches that kind of phone then. Everything
/// else is one phone's, or one push's.
const PUSH_CREDENTIALS_CODES: [&str; 3] = [
    "InvalidCredentials",
    "MismatchSenderId",
    "InvalidProviderToken",
];

/// A push whose receipt Expo gave.
#[derive(Debug, Clone)]
pub(crate) struct PushReceiptRead {
    /// The kind of phone it went to: `ios` or `android`. None for one noted before an update.
    pub(crate) device_type: Option<String>,
    /// When Expo took it, in milliseconds.
    pub(crate) sent_at: i64,
    pub(crate) is_delivered: bool,
    /// Expo's code for one that was not delivered.
    pub(crate) code: Option<String>,
}

impl PushReceiptRead {
    fn refused_credentials(&self) -> Option<&str> {
        let code = self.code.as_deref().filter(|_| !self.is_delivered);
        code.filter(|code| PUSH_CREDENTIALS_CODES.contains(code))
    }
}

/// What the receipts that were read together say of the server's pushes, which go through the
/// push relay when `is_relay` (`ServerPushDeliveryReports.record`). Refused credentials refuse
/// every push, so each kind of phone is told of once, and as the pushes went out: one that was
/// delivered after the credentials were mended ends what one before it said.
pub(crate) fn push_reports(
    receipts: &[PushReceiptRead],
    is_relay: bool,
) -> Vec<ServerDeliveryReport> {
    let mut latest = BTreeMap::<(Option<&str>, bool), &PushReceiptRead>::new();
    for receipt in receipts {
        if receipt.is_delivered || receipt.refused_credentials().is_some() {
            let kind = (receipt.device_type.as_deref(), receipt.is_delivered);
            let known = latest.entry(kind).or_insert(receipt);
            if receipt.sent_at > known.sent_at {
                *known = receipt;
            }
        }
    }
    let mut latest: Vec<&PushReceiptRead> = latest.into_values().collect();
    latest.sort_by_key(|receipt| (receipt.sent_at, !receipt.is_delivered));
    let report = |receipt: &PushReceiptRead| {
        let channel = ServerSendingChannel::Push;
        let said = match receipt.refused_credentials() {
            None => ServerDeliveryReport::delivered(channel),
            Some(code) => ServerDeliveryReport::not_delivered(
                channel,
                DeliveryFailureKind::Account,
                refused_push_credentials(code, is_relay),
            ),
        };
        ServerDeliveryReport {
            path: receipt.device_type.clone(),
            ..said
        }
    };
    latest.into_iter().map(report).collect()
}

/// Who can mend push credentials that are refused with `code`: the relay's are OneUptime's.
fn refused_push_credentials(code: &str, is_relay: bool) -> String {
    let (whose, what_to_do) = if is_relay {
        ("the OneUptime push relay", "Contact OneUptime support.")
    } else {
        (
            "the Expo project of EXPO_ACCESS_TOKEN",
            "Check that project's push credentials in Expo.",
        )
    };
    format!("Apple or Google refused the push credentials of {whose} ({code}). {what_to_do}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeliveryFailureKind::{Account, Recipient, Sender, Unclear};

    const FROM: &str = "+14155550100";
    const TO: &str = "+447700900100";

    fn of_twilio(error_code: Option<&str>) -> PhoneReport<'_> {
        PhoneReport {
            provider: DeliveryProvider::Twilio,
            from: Some(FROM),
            to: Some(TO),
            error_code,
            said: Some("Delivery status: Failed. Message ID: SM1."),
        }
    }

    fn failure(report: &ServerDeliveryReport) -> Option<(DeliveryFailureKind, &str)> {
        let (kind, why) = report.failure.as_ref()?;
        Some((*kind, why.as_str()))
    }

    #[test]
    fn a_failed_sms_is_told_with_twilio_s_code_and_its_way() {
        for (code, kind, country, why) in [
            (
                Some("30034"),
                Sender,
                Some("+44"),
                "Twilio error 30034: The sending number is not registered for A2P 10DLC, which US carriers require.",
            ),
            (
                Some("30002"),
                Sender,
                None,
                "Twilio error 30002: The Twilio account was suspended before the SMS went out.",
            ),
            (
                Some("30003"),
                Recipient,
                None,
                "Twilio error 30003: The phone is off or out of reach.",
            ),
            (Some("99999"), Unclear, None, "Twilio error 99999"),
            (
                None,
                Unclear,
                None,
                "The SMS was not delivered, and Twilio gave no error code.",
            ),
        ] {
            let report = of_twilio(code).of_sms(false);
            assert_eq!(failure(&report), Some((kind, why)));
            assert_eq!(report.destination.as_deref(), country, "{code:?}");
            assert_eq!(report.path.as_deref(), Some(FROM));
            assert_eq!(report.recipient.as_deref(), Some(TO));
        }
        let delivered = of_twilio(None).of_sms(true);
        assert_eq!(delivered.failure, None);
        assert_eq!(delivered.destination.as_deref(), Some("+44"));
        assert_eq!(delivered.path.as_deref(), Some(FROM));
    }

    #[test]
    fn a_call_is_told_by_whether_it_was_connected() {
        let failed = of_twilio(None).of_call(false);
        let why = "The call could not be connected, and Twilio gave no error code.";
        assert_eq!(failure(&failed), Some((Unclear, why)));
        let connected = of_twilio(None).of_call(true);
        assert_eq!(connected.failure, None);
        // A call is kept with no country.
        assert_eq!((failed.destination, connected.destination), (None, None));
    }

    #[test]
    fn another_provider_is_told_in_its_own_words_and_never_by_twilio_s_codes() {
        for (said, code, why) in [
            (None, None, "The SMS was not delivered."),
            (
                None,
                Some("30034"),
                "The SMS was not delivered (error 30034).",
            ),
            (Some("Modem is off."), None, "Modem is off."),
            (
                Some("No route to +44 7700 900100"),
                Some("503"),
                "No route to [number] (error 503)",
            ),
            (
                Some("Trunk down (SIP 503)"),
                Some("503"),
                "Trunk down (SIP 503)",
            ),
        ] {
            let report = PhoneReport {
                provider: DeliveryProvider::SmsAndCallGateway,
                error_code: code,
                said,
                ..of_twilio(None)
            };
            let report = report.of_sms(false);
            assert_eq!(failure(&report), Some((Unclear, why)));
            assert_eq!(report.destination, None);
        }
    }

    #[test]
    fn a_number_is_one_way_however_it_is_written() {
        for (written, way) in [
            (Some(" +1 (415) 555-0100 "), Some(FROM)),
            (Some("14155550100"), Some(FROM)),
            (Some("OneUptime"), Some("OneUptime")),
            (Some("60123"), Some("60123")),
            (Some(" "), None),
            (None, None),
        ] {
            assert_eq!(in_one_way(written).as_deref(), way, "{written:?}");
        }
    }

    /// Node's `WhatsAppSendFailure.test.ts` and `ServerDeliveryReports`.
    #[test]
    fn a_failed_whatsapp_message_is_told_by_meta_s_code() {
        for (error, kind, why) in [
            (
                json!({ "code": 131031, "title": "Business account locked" }),
                Account,
                "Meta error 131031: Meta has locked the WhatsApp Business account.",
            ),
            (
                json!({ "code": "131026", "title": "Message undeliverable" }),
                Recipient,
                "Meta error 131026: Meta could not deliver the message to this number, for example because it does not use WhatsApp.",
            ),
            (
                json!({ "code": 130429 }),
                Sender,
                "Meta error 130429: Meta asked the account to send fewer messages.",
            ),
            (
                json!({ "code": 131000, "message": "Failed for +14155550100" }),
                Unclear,
                "Failed for [number] (Meta error 131000)",
            ),
            (
                json!({ "title": " " }),
                Unclear,
                "Meta could not deliver the WhatsApp message.",
            ),
        ] {
            let report = json!({ "recipient_id": "14155550100", "errors": [error] });
            let told = whatsapp_report(WhatsAppDeliveryStatus::Failed, &report);
            let told = told.as_ref();
            assert_eq!(told.and_then(failure), Some((kind, why)));
            let recipient = told.and_then(|told| told.recipient.as_deref());
            assert_eq!(recipient, Some(FROM));
        }
    }

    #[test]
    fn a_bounce_is_kept_with_its_recipient_and_spam_says_nothing() {
        use EmailDeliveryEventKind::{Bounced, Delivered, Spam};

        for (detail, code, said) in [
            (
                Some("550 5.1.1 No such user"),
                Some("5.1.1"),
                ": 550 5.1.1 No such user",
            ),
            (Some("No such user"), Some("550"), ": 550 No such user"),
            (Some("Mailbox full"), None, ": Mailbox full"),
            (None, Some("550"), ": 550"),
            (Some(" "), None, "."),
            (None, None, "."),
        ] {
            let report = email_report(Bounced, Some(" ada@example.com "), detail, code);
            let report = report.as_ref();
            let why = format!("The recipient's mail server refused the email for good{said}");
            let told = report.and_then(failure);
            assert_eq!(told, Some((Recipient, why.as_str())), "{detail:?} {code:?}");
            let recipient = report.and_then(|report| report.recipient.as_deref());
            assert_eq!(recipient, Some("ada@example.com"));
        }
        let delivered = email_report(Delivered, Some("ada@example.com"), None, None);
        assert!(delivered.is_some_and(|report| report.failure.is_none()));
        assert_eq!(
            email_report(Spam, Some("ada@example.com"), None, None),
            None
        );
    }

    fn push(phone: Option<&str>, sent_at: i64, code: Option<&str>) -> PushReceiptRead {
        PushReceiptRead {
            device_type: phone.map(str::to_owned),
            sent_at,
            is_delivered: code.is_none(),
            code: code.map(str::to_owned),
        }
    }

    /// What is told of `receipts`: the kind of phone, and why its pushes are refused.
    fn told(receipts: &[PushReceiptRead], is_relay: bool) -> Vec<(String, String)> {
        let reports = push_reports(receipts, is_relay).into_iter();
        let each = reports.map(|report| {
            let why = report.failure.map(|(kind, why)| {
                assert_eq!(kind, Account);
                why
            });
            (
                report.path.unwrap_or_default(),
                why.unwrap_or_else(|| "delivered".to_owned()),
            )
        });
        each.collect()
    }

    /// Node's `ServerPushDeliveryReports.test.ts`.
    #[test]
    fn refused_push_credentials_are_told_once_for_each_kind_of_phone() {
        const RELAY_S: &str = "Apple or Google refused the push credentials of the OneUptime push relay (InvalidCredentials). Contact OneUptime support.";
        const OWN: &str = "Apple or Google refused the push credentials of the Expo project of EXPO_ACCESS_TOKEN (MismatchSenderId). Check that project's push credentials in Expo.";

        let refused = |sent_at| push(Some("ios"), sent_at, Some("InvalidCredentials"));
        let many: Vec<_> = (0..300).map(refused).collect();
        let ios = |said: &str| ("ios".to_owned(), said.to_owned());
        assert_eq!(told(&many, true), [ios(RELAY_S)]);
        let android = push(Some("android"), 1, Some("MismatchSenderId"));
        let android = told(&[android], false);
        assert_eq!(android, [("android".to_owned(), OWN.to_owned())]);

        let went = |sent_at| push(Some("ios"), sent_at, None);
        assert_eq!(
            told(&[went(5), refused(0)], true),
            [ios(RELAY_S), ios("delivered")]
        );
        assert_eq!(
            told(&[refused(5), went(0)], true),
            [ios("delivered"), ios(RELAY_S)]
        );
    }

    #[test]
    fn what_is_one_phone_s_or_one_push_s_is_not_told() {
        for code in [
            "DeviceNotRegistered",
            "MessageTooBig",
            "MessageRateExceeded",
            "DeveloperError",
            "ExpoError",
            "ProviderError",
            "SomethingNew",
        ] {
            let receipts = [push(Some("ios"), 1, Some(code))];
            assert!(told(&receipts, true).is_empty(), "{code}");
        }
        let without_a_code = PushReceiptRead {
            is_delivered: false,
            ..push(Some("ios"), 1, None)
        };
        assert!(told(&[without_a_code], true).is_empty());
        assert!(told(&[], true).is_empty());
    }

    #[test]
    fn a_delivered_push_is_told_once_for_each_kind_of_phone() {
        let receipts = [
            push(Some("ios"), 1, None),
            push(Some("ios"), 2, None),
            push(Some("android"), 3, None),
            // One that was noted before an update.
            push(None, 4, None),
        ];
        let kinds = ["ios", "android", ""].map(|kind| (kind.to_owned(), "delivered".to_owned()));
        assert_eq!(told(&receipts, true), kinds);
    }

    #[test]
    fn a_whatsapp_message_that_was_read_arrived_and_one_that_was_sent_says_nothing() {
        let report = json!({ "recipient_id": "14155550100" });
        assert_eq!(whatsapp_report(WhatsAppDeliveryStatus::Sent, &report), None);
        for status in [
            WhatsAppDeliveryStatus::Delivered,
            WhatsAppDeliveryStatus::Read,
        ] {
            let told = whatsapp_report(status, &report);
            assert!(told.is_some_and(
                |told| told.failure.is_none() && told.recipient.as_deref() == Some(FROM)
            ));
        }
    }
}
