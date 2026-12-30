//! What is written of an SMS or a call once its provider took it, and once it is over: on its own
//! log, and on the notification of the page it was sent for (Node's `OnCallSentLine.ts` and
//! `CallOutcome.ts`).
//!
//! The Dashboard reads these sentences back to say them in the reader's language
//! (`OnCallSentLine.ts`), and so do an incident's feed and who was told about it, for how a call
//! ended, and the check of a person's methods, for why an SMS did not arrive
//! (`ou-domain-incidents`: `paging_feed/text.rs`, `incidents_api/who_was_told/log_status.rs`,
//! `readiness/deliveries.rs`). Whoever changes one changes its readers with it.

use serde::{Deserialize, Serialize};

use super::gateway_client::sent_to_gateway;
use super::provider_words::provider_name;
use super::{ProviderDispatchResult, TelephonyProviderKind};

/// What the log of an SMS says until its provider answers.
pub const SENDING_SMS: &str = "Sending SMS...";

/// What the log of a call says until its provider answers.
pub const PLACING_CALL: &str = "Placing call...";

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CallEnd {
    /// It was picked up, and lasted this many seconds, where the provider says how many.
    Answered {
        seconds: Option<u64>,
    },
    RangOut,
    /// The line was busy, which is also what many phones say when the call is declined.
    Busy,
    /// It could not be put through.
    NotConnected,
    /// Voicemail picked it up, and whether a message was left, where that is known.
    Voicemail {
        is_message_left: Option<bool>,
    },
    Fax,
}

impl CallEnd {
    /// How a call ended whose log has `status`. `None` for one that has not, or in no way that
    /// says something of its person.
    pub fn of_log_status(status: &str) -> Option<Self> {
        match status.trim() {
            "Success" => Some(Self::Answered { seconds: None }),
            "Missed Call" => Some(Self::RangOut),
            "Busy" => Some(Self::Busy),
            "Error" | "Failed" => Some(Self::NotConnected),
            "Voicemail" => Some(Self::Voicemail {
                is_message_left: None,
            }),
            _ => None,
        }
    }

    /// What the call's log says.
    pub fn log_status(self) -> &'static str {
        match self {
            Self::Answered { .. } => "Success",
            Self::RangOut | Self::Fax => "Missed Call",
            Self::Busy => "Busy",
            Self::NotConnected => "Error",
            Self::Voicemail { .. } => "Voicemail",
        }
    }

    /// What the notification of the call's page says. One that was picked up is sent, and no
    /// more, until its person presses a key.
    pub fn page_status(self) -> &'static str {
        match self {
            Self::Answered { .. } => "Sent",
            Self::NotConnected => "Error",
            _ => "Not Answered",
        }
    }

    /// The same in words, after the call's ID where there is one.
    pub fn line(self, call_id: Option<&str>) -> String {
        let sentence = match self {
            Self::Answered { seconds: None } => "The call was answered.".to_owned(),
            Self::Answered { seconds: Some(1) } => {
                "The call was answered and lasted 1 second.".to_owned()
            }
            Self::Answered {
                seconds: Some(seconds),
            } => format!("The call was answered and lasted {seconds} seconds."),
            Self::RangOut => "The call was not answered: it rang out.".to_owned(),
            Self::Busy => {
                "The call was not answered: the line was busy, or the call was declined.".to_owned()
            }
            Self::NotConnected => "The call could not be connected.".to_owned(),
            Self::Voicemail { is_message_left } => {
                let message = match is_message_left {
                    Some(true) => ", and a message was left",
                    Some(false) => ", and no message was left",
                    None => "",
                };
                format!("The call was not answered: it went to voicemail{message}.")
            }
            Self::Fax => "The call was not answered: a fax machine picked up.".to_owned(),
        };
        after_call_id(call_id, sentence)
    }
}

fn after_call_id(call_id: Option<&str>, sentence: String) -> String {
    match call_id {
        Some(id) => format!("Call ID: {id}. {sentence}"),
        None => sentence,
    }
}

/// What a provider reports of an SMS: "Delivery status: Undelivered. Message ID: SM0123. Provider
/// error code: 30003."
pub fn delivery_status_line(
    status: &str,
    message_id: Option<&str>,
    error_code: Option<&str>,
) -> String {
    let named = [
        ("Message ID", message_id),
        ("Provider error code", error_code),
    ];
    let mut line = format!("Delivery status: {status}.");
    for (name, value) in named {
        if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
            line.push_str(&format!(" {name}: {value}."));
        }
    }
    line
}

/// How an SMS or a call stands once its provider took it: what its log says, and the notification
/// of the page it was sent for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenMessage {
    pub log_status: &'static str,
    pub log_message: String,
    pub page_status: &'static str,
    pub page_message: String,
    /// What the provider knows it by.
    pub provider_id: Option<String>,
}

impl TakenMessage {
    /// A call or an SMS, as [`Self::call`] and [`Self::sms`] have it.
    pub fn of(is_call: bool, taken: ProviderDispatchResult, is_awaited: bool) -> Self {
        if is_call {
            Self::call(taken, is_awaited)
        } else {
            Self::sms(taken, is_awaited)
        }
    }

    /// An SMS. `is_awaited`: its provider was told where to report what becomes of it. Twilio
    /// reports each step, so that one is on its way until it does. Of the others not all do, and
    /// theirs count as sent.
    pub fn sms(taken: ProviderDispatchResult, is_awaited: bool) -> Self {
        let is_on_its_way = is_awaited && taken.provider == TelephonyProviderKind::Twilio;
        let line = taken_line(&taken, false);
        // SNPP gateways answer with a status sentence ("Message Sent Successfully"), not a
        // per-message ID; keep it in the log message, not in `providerMessageId`.
        let provider_id = if taken.provider == TelephonyProviderKind::Snpp {
            None
        } else {
            taken.external_id
        };
        Self {
            log_status: if is_on_its_way { "Sending" } else { "Sent" },
            log_message: line.clone(),
            page_status: "Sent",
            page_message: line,
            provider_id,
        }
    }

    /// A call. One whose provider will report how it ended is ringing until it does. Where nobody
    /// will, it counts as made.
    pub fn call(taken: ProviderDispatchResult, is_awaited: bool) -> Self {
        let (log_status, page_status, log_message, page_message) = match taken.call_end {
            Some(end) => {
                let line = end.line(id_of(&taken));
                (end.log_status(), end.page_status(), line.clone(), line)
            }
            None if is_awaited => (
                "Calling",
                "Sent",
                taken_line(&taken, true),
                still_ringing_line(&taken),
            ),
            None => {
                let line = taken_line(&taken, true);
                ("Success", "Sent", line.clone(), line)
            }
        };
        Self {
            log_status,
            log_message,
            page_status,
            page_message,
            provider_id: taken.external_id,
        }
    }
}

fn id_of(taken: &ProviderDispatchResult) -> Option<&str> {
    let id = taken.external_id.as_deref()?.trim();
    (!id.is_empty()).then_some(id)
}

/// That the provider took the message, and by which ID it knows it.
fn taken_line(taken: &ProviderDispatchResult, is_call: bool) -> String {
    match (taken.provider, id_of(taken)) {
        (TelephonyProviderKind::Gateway, _) => sent_to_gateway(taken.status_code),
        // A pager's server gives no ID. It answers with a code and words.
        (TelephonyProviderKind::Snpp, Some(words)) => {
            format!("Accepted by SNPP server ({} {words}).", taken.status_code)
        }
        (_, Some(id)) if is_call => format!("Call ID: {id}"),
        (_, Some(id)) => format!("Message ID: {id}"),
        (provider, None) => format!("Accepted by {}.", provider_name(provider, is_call)),
    }
}

/// That the call is still ringing, and who will say how it ended.
fn still_ringing_line(taken: &ProviderDispatchResult) -> String {
    let name = provider_name(taken.provider, true);
    let mut letters = name.chars();
    let name: String = letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default();
    let sentence = format!("{name} placed the call, and will say how it ended.");
    after_call_id(id_of(taken), sentence)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn taken(provider: TelephonyProviderKind, id: Option<&str>) -> ProviderDispatchResult {
        ProviderDispatchResult {
            provider,
            external_id: id.map(str::to_owned),
            status_code: 200,
            call_end: None,
        }
    }

    /// Word for word as `OnCallSentLine.ts` writes and reads them.
    #[test]
    fn a_call_s_end_is_said_in_the_words_its_readers_know() {
        let voicemail = |is_message_left| CallEnd::Voicemail { is_message_left };
        for (end, log, page, sentence) in [
            (
                CallEnd::Answered { seconds: None },
                "Success",
                "Sent",
                "The call was answered.",
            ),
            (
                CallEnd::Answered { seconds: Some(1) },
                "Success",
                "Sent",
                "The call was answered and lasted 1 second.",
            ),
            (
                CallEnd::Answered { seconds: Some(42) },
                "Success",
                "Sent",
                "The call was answered and lasted 42 seconds.",
            ),
            (
                CallEnd::RangOut,
                "Missed Call",
                "Not Answered",
                "The call was not answered: it rang out.",
            ),
            (
                CallEnd::Busy,
                "Busy",
                "Not Answered",
                "The call was not answered: the line was busy, or the call was declined.",
            ),
            (
                CallEnd::NotConnected,
                "Error",
                "Error",
                "The call could not be connected.",
            ),
            (
                voicemail(Some(true)),
                "Voicemail",
                "Not Answered",
                "The call was not answered: it went to voicemail, and a message was left.",
            ),
            (
                voicemail(Some(false)),
                "Voicemail",
                "Not Answered",
                "The call was not answered: it went to voicemail, and no message was left.",
            ),
            (
                voicemail(None),
                "Voicemail",
                "Not Answered",
                "The call was not answered: it went to voicemail.",
            ),
            (
                CallEnd::Fax,
                "Missed Call",
                "Not Answered",
                "The call was not answered: a fax machine picked up.",
            ),
        ] {
            assert_eq!(end.log_status(), log, "{end:?}");
            assert_eq!(end.page_status(), page, "{end:?}");
            assert_eq!(end.line(None), sentence);
            assert_eq!(
                end.line(Some("CA0123")),
                format!("Call ID: CA0123. {sentence}")
            );
        }
        for not_over in ["Calling", "Queued", "Low Balance", ""] {
            assert_eq!(CallEnd::of_log_status(not_over), None, "{not_over}");
        }
    }

    #[test]
    fn a_report_of_an_sms_names_the_message_and_the_code_it_failed_with() {
        assert_eq!(
            delivery_status_line("Undelivered", Some("SM0123"), Some("30003")),
            "Delivery status: Undelivered. Message ID: SM0123. Provider error code: 30003."
        );
        assert_eq!(
            delivery_status_line("Delivered", Some(" "), None),
            "Delivery status: Delivered."
        );
    }

    #[test]
    fn an_sms_is_on_its_way_only_until_twilio_reports_it() {
        use TelephonyProviderKind::{Gateway, Smpp, Snpp, Telnyx, Twilio};

        for (provider, id, is_awaited, status, line) in [
            (Twilio, Some("SM1"), true, "Sending", "Message ID: SM1"),
            (Twilio, Some("SM1"), false, "Sent", "Message ID: SM1"),
            (Telnyx, Some("4031"), true, "Sent", "Message ID: 4031"),
            (
                Gateway,
                Some("log-1"),
                true,
                "Sent",
                "Sent to the SMS and call gateway (HTTP 200).",
            ),
            (
                Snpp,
                Some("Page sent"),
                false,
                "Sent",
                "Accepted by SNPP server (200 Page sent).",
            ),
            (Smpp, None, false, "Sent", "Accepted by SMPP."),
        ] {
            let stands = TakenMessage::sms(taken(provider, id), is_awaited);
            assert_eq!((stands.log_status, stands.page_status), (status, "Sent"));
            assert_eq!(stands.log_message, line);
            assert_eq!(stands.page_message, line);
            let expected_id = if provider == Snpp { None } else { id };
            assert_eq!(stands.provider_id.as_deref(), expected_id);
        }
    }

    #[test]
    fn a_call_rings_until_its_provider_says_how_it_ended() {
        use TelephonyProviderKind::{Gateway, SipVoiceGateway, Telnyx, Twilio};

        for (provider, page) in [
            (
                Twilio,
                "Call ID: C1. Twilio placed the call, and will say how it ended.",
            ),
            (
                Gateway,
                "Call ID: C1. The SMS and call gateway placed the call, and will say how it ended.",
            ),
            (
                Telnyx,
                "Call ID: C1. Telnyx placed the call, and will say how it ended.",
            ),
        ] {
            let ringing = TakenMessage::call(taken(provider, Some("C1")), true);
            assert_eq!(
                (ringing.log_status, ringing.page_status),
                ("Calling", "Sent")
            );
            assert_eq!(ringing.page_message, page);
            // Nobody will say how it ended: made, as far as anybody knows.
            let made = TakenMessage::call(taken(provider, Some("C1")), false);
            assert_eq!((made.log_status, made.page_status), ("Success", "Sent"));
            assert_eq!(made.page_message, made.log_message);
        }
        // One that is over already waits for nobody.
        let over = ProviderDispatchResult {
            call_end: Some(CallEnd::Busy),
            ..taken(SipVoiceGateway, Some("C1"))
        };
        let over = TakenMessage::call(over, true);
        assert_eq!(
            (over.log_status, over.page_status),
            ("Busy", "Not Answered")
        );
        assert_eq!(over.page_message, over.log_message);
    }
}
