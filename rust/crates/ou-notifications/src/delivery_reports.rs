//! What the providers say later of a message they took, counted for OneUptime
//! Health > Delivery (#14868, the Node release's `recordDelivery` and
//! `recordComplaint` in its callbacks, receipts and email events): an SMS
//! delivered or not, a call answered or not, a WhatsApp message delivered or
//! not, a push Apple or Google took or not, an email delivered, bounced for
//! good or marked as spam.
//!
//! Each message's final status is counted once: by the callback that moved the
//! message's own log into it, never by every callback. Whose account a message
//! went out on is said by the address its provider calls back on
//! (`?providerConfig=project` for a project's own account, nothing for the
//! server's: Node's `StatusCallbackProviderConfig`); a message sent before the
//! address said it is read as the server's.
//!
//! Each is also recorded in `notification.delivery.count`, by the provider that
//! took it, and how long after its log was written - as the provider took it -
//! it ended so, in `notification.delivery.duration` (`recordDelivery`).

use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_delivery_ledger::reason::{self, ReasonSource};

use crate::messaging_push::WhatsAppDeliveryStatus;
use crate::whatsapp_store::WhatsAppStatusMoved;
use ou_delivery_ledger::{
    count_complaint, count_delivery, DeliveryChannel, DeliveryConfig, DeliveryProvider,
    DeliveryReport, DeliveryStatus,
};

/// What a message's own log says of it, for its final status: the provider that took it,
/// whose account, whether it paged someone on call, its project, and when the log was
/// written, as the provider took the message.
#[derive(Debug, Clone, Copy)]
pub struct ReportedMessage<'a> {
    pub provider: DeliveryProvider,
    pub config: DeliveryConfig,
    pub is_on_call_page: bool,
    pub project_id: Option<&'a str>,
    pub written_at: Option<DateTime<Utc>>,
}

/// How long since `written_at` (`getMillisecondsSince`): a clock a little behind another
/// server's is no time below zero. `None` for no time written.
pub fn time_since(written_at: Option<DateTime<Utc>>) -> Option<Duration> {
    written_at.map(|at| (Utc::now() - at).to_std().unwrap_or(Duration::ZERO))
}

/// The final status of a message `message` names, with its time.
fn report_of(
    channel: DeliveryChannel,
    message: ReportedMessage<'_>,
    status: DeliveryStatus,
    time_to_status: Option<Duration>,
    failure_reason: Option<String>,
) -> DeliveryReport {
    DeliveryReport {
        channel,
        config: message.config,
        provider: message.provider,
        is_on_call_page: message.is_on_call_page,
        status,
        time_to_status,
        failure_reason,
        project_id: message.project_id.map(str::to_string),
    }
}

/// The query parameter the status callback's address says a project's account
/// with (`PROVIDER_CONFIG_QUERY_PARAMETER`).
pub const PROVIDER_CONFIG_QUERY_PARAMETER: &str = "providerConfig";

/// The status callback's address, saying whose account the message went out
/// on (`withProviderConfig`): `?providerConfig=project` for a project's own,
/// nothing for the server's. A fragment the address carries (Twilio's retry
/// settings) stays after it.
pub fn with_provider_config(url: &str, on_project_account: bool) -> String {
    if !on_project_account {
        return url.to_string();
    }
    let (address, fragment) = match url.split_once('#') {
        Some((address, fragment)) => (address, Some(fragment)),
        None => (url, None),
    };
    let separator = if address.contains('?') { '&' } else { '?' };
    let mut marked = format!("{address}{separator}{PROVIDER_CONFIG_QUERY_PARAMETER}=project");
    if let Some(fragment) = fragment {
        marked.push('#');
        marked.push_str(fragment);
    }
    marked
}

/// Whose account a status callback's message went out on, from its query
/// (`getProviderConfigOfCallback`): anything but `project` is the server's.
pub fn provider_config_of_query(query: Option<&str>) -> DeliveryConfig {
    let is_project = query.unwrap_or_default().split('&').any(|pair| {
        pair.split_once('=').is_some_and(|(name, value)| {
            name == PROVIDER_CONFIG_QUERY_PARAMETER && value == "project"
        })
    });
    if is_project {
        DeliveryConfig::Project
    } else {
        DeliveryConfig::Server
    }
}

/// The final status an SMS log's status is (`getDeliveryStatusOfSms`): `None`
/// for a status that is not final.
pub fn sms_delivery_status(status: Option<&str>) -> Option<DeliveryStatus> {
    match status?.trim() {
        "Delivered" => Some(DeliveryStatus::Delivered),
        "Undelivered" => Some(DeliveryStatus::Undelivered),
        "Failed" => Some(DeliveryStatus::Failed),
        _ => None,
    }
}

/// How a call ended, by the status its log is moved to (`CallOutcome.deliveryStatus`):
/// answered - by a person, or their voicemail - not answered (rang out, busy,
/// declined), or failed. `None` for a status that is no outcome.
pub fn call_delivery_status(status: &str) -> Option<DeliveryStatus> {
    match status.trim() {
        "Success" | "Voicemail" => Some(DeliveryStatus::Answered),
        "Missed Call" | "Busy" => Some(DeliveryStatus::NotAnswered),
        "Error" | "Failed" => Some(DeliveryStatus::Failed),
        _ => None,
    }
}

/// Counts an SMS's final status, once: when its log moved from a status that
/// was not final into one that is (`recordDelivery`), timed from its log's writing.
pub fn count_sms_report(
    previous: Option<&str>,
    next: &str,
    message: ReportedMessage<'_>,
    failure_reason: Option<String>,
) {
    if sms_delivery_status(previous).is_some() {
        return;
    }
    let Some(status) = sms_delivery_status(Some(next)) else {
        return;
    };
    let took = time_since(message.written_at);
    count_delivery(report_of(
        DeliveryChannel::Sms,
        message,
        status,
        took,
        failure_reason,
    ));
}

/// Counts how a call ended (`recordCallEnd`): once a call, by the callback that
/// wrote how it ended, timed from its placing, as every provider but Twilio
/// timed it.
pub fn count_call_report(next: &str, message: ReportedMessage<'_>) {
    let Some(status) = call_delivery_status(next) else {
        return;
    };
    let took = time_since(message.written_at);
    count_delivery(report_of(
        DeliveryChannel::Call,
        message,
        status,
        took,
        None,
    ));
}

/// [`count_call_report`] for a Twilio call, timed as Node's `getTimeToCallOutcomeInMs` timed
/// it: one answered to the moment it was answered - its time since it was placed less how long
/// Twilio says it `lasted`, and no time when Twilio does not say - and any other to now.
pub fn count_twilio_call_report(
    next: &str,
    message: ReportedMessage<'_>,
    lasted: Option<Duration>,
) {
    let Some(status) = call_delivery_status(next) else {
        return;
    };
    let since_placed = time_since(message.written_at);
    let took = if status == DeliveryStatus::Answered {
        since_placed
            .zip(lasted)
            .map(|(since_placed, lasted)| since_placed.saturating_sub(lasted))
    } else {
        since_placed
    };
    count_delivery(report_of(
        DeliveryChannel::Call,
        message,
        status,
        took,
        None,
    ));
}

/// Twilio's error code of a status callback, as a reason (`of(Twilio, ErrorCode)`).
pub fn twilio_reason(error_code: Option<&str>) -> Option<String> {
    error_code.and_then(|code| reason::of(ReasonSource::Twilio, code))
}

/// A mail server's reply code in a bounce's code or words: "550" of "550 5.1.1
/// ..." (`SMTP_REPLY_CODE`, `/(?:^|[^\d.])([245]\d{2})(?![\d.])/`), never the
/// digits of an address or a host.
pub fn smtp_reply_code(text: &str) -> Option<&str> {
    let bytes = text.as_bytes();
    (0..bytes.len().saturating_sub(2)).find_map(|start| {
        let before_ok =
            start == 0 || !(bytes[start - 1].is_ascii_digit() || bytes[start - 1] == b'.');
        let digits = &bytes[start..start + 3];
        let after = bytes.get(start + 3);
        let after_ok = after.is_none_or(|b| !(b.is_ascii_digit() || *b == b'.'));
        (before_ok
            && matches!(digits[0], b'2' | b'4' | b'5')
            && digits[1].is_ascii_digit()
            && digits[2].is_ascii_digit()
            && after_ok)
            .then(|| text.get(start..start + 3))
            .flatten()
    })
}

/// Why an email bounced, as a reason (`EmailEventRecorder.getReason`): the mail
/// server's reply code in the event's code, else in its words.
pub fn bounce_reason(code: Option<&str>, detail: Option<&str>) -> Option<String> {
    [code, detail]
        .into_iter()
        .flatten()
        .find_map(smtp_reply_code)
        .and_then(|reply| reason::of(ReasonSource::Smtp, reply))
}

/// The mail service an email event's route is named for, as `notification.delivery.count`
/// names it (`EmailEventProvider`'s): none for a route it does not know.
pub fn email_event_provider(route: &str) -> DeliveryProvider {
    match route {
        "sendgrid" => DeliveryProvider::SendGrid,
        "mailgun" => DeliveryProvider::Mailgun,
        "postmark" => DeliveryProvider::Postmark,
        "resend" => DeliveryProvider::Resend,
        "amazon-ses" => DeliveryProvider::AmazonSes,
        _ => DeliveryProvider::None,
    }
}

/// How the mail service said an email of the server's own settings ended, as
/// OneUptime Health counts it (`EmailEventRecorder.count`): delivered, bounced
/// for good (never arrived, with the reply code), or marked as spam (a
/// complaint: it arrived, and has no final status of its own). `message` is
/// the email's log, its provider the mail service the event came from; the
/// time is the event's arrival less the log's writing.
pub fn count_email_event(
    is_delivered: bool,
    is_complaint: bool,
    message: ReportedMessage<'_>,
    failure_reason: Option<String>,
) {
    if is_complaint {
        count_complaint(
            DeliveryChannel::Email,
            DeliveryConfig::Server,
            message.is_on_call_page,
            message.project_id.map(str::to_string),
        );
        return;
    }
    let status = if is_delivered {
        DeliveryStatus::Delivered
    } else {
        DeliveryStatus::Undelivered
    };
    let took = time_since(message.written_at);
    count_delivery(report_of(
        DeliveryChannel::Email,
        ReportedMessage {
            config: DeliveryConfig::Server,
            ..message
        },
        status,
        took,
        if is_delivered { None } else { failure_reason },
    ));
}

/// The final status a WhatsApp message's status is (`getDeliveryStatusOfWhatsApp`):
/// delivered once Meta says it reached the phone, or that it was read; failed
/// when Meta could not deliver it. `None` for any other.
pub fn whatsapp_delivery_status(status: Option<WhatsAppDeliveryStatus>) -> Option<DeliveryStatus> {
    match status? {
        WhatsAppDeliveryStatus::Delivered | WhatsAppDeliveryStatus::Read => {
            Some(DeliveryStatus::Delivered)
        }
        WhatsAppDeliveryStatus::Failed => Some(DeliveryStatus::Failed),
        WhatsAppDeliveryStatus::Sent => None,
    }
}

/// Counts a WhatsApp message's final status, once: when Meta's status moved its log from one
/// that was not final into one that is (`recordDelivery`), with Meta's code when it failed.
/// Every WhatsApp message goes out through the server's own WhatsApp Business account.
pub fn count_whatsapp_report(
    moved: &WhatsAppStatusMoved,
    next: WhatsAppDeliveryStatus,
    item: &serde_json::Value,
) {
    if whatsapp_delivery_status(moved.from).is_some() {
        return;
    }
    let Some(status) = whatsapp_delivery_status(Some(next)) else {
        return;
    };
    let failure_reason = item
        .pointer("/errors/0/code")
        .and_then(|code| match code {
            serde_json::Value::Number(number) => number.as_i64(),
            serde_json::Value::String(text) => text.trim().parse().ok(),
            _ => None,
        })
        .and_then(|code| reason::of_number(ReasonSource::Meta, code));
    count_delivery(DeliveryReport {
        channel: DeliveryChannel::WhatsApp,
        config: DeliveryConfig::Server,
        provider: DeliveryProvider::MetaWhatsApp,
        is_on_call_page: moved.is_on_call_page,
        status,
        time_to_status: time_since(moved.created_at),
        failure_reason,
        project_id: moved.project_id.map(|id| id.to_string()),
    });
}

/// Counts what Expo's receipt said of a push it took (`ExpoPushReceiptService.recordDelivery`):
/// delivered when Apple or Google took it, never delivered otherwise, with Expo's code. Expo
/// took it with this server's token, or through OneUptime's push relay; a receipt says nothing
/// of when it was delivered, so it is not timed.
pub fn count_push_receipt(
    is_ok: bool,
    error_code: Option<&str>,
    via_relay: bool,
    is_on_call_page: bool,
    project_id: Option<&str>,
) {
    count_delivery(DeliveryReport {
        channel: DeliveryChannel::Push,
        config: DeliveryConfig::Server,
        provider: if via_relay {
            DeliveryProvider::PushRelay
        } else {
            DeliveryProvider::Expo
        },
        time_to_status: None,
        is_on_call_page,
        // The phone's app is gone (never delivered), or Expo, Apple or Google could not send it.
        status: if is_ok {
            DeliveryStatus::Delivered
        } else if error_code == Some("DeviceNotRegistered") {
            DeliveryStatus::Undelivered
        } else {
            DeliveryStatus::Failed
        },
        failure_reason: if is_ok {
            None
        } else {
            error_code.and_then(|code| reason::of(ReasonSource::Expo, code))
        },
        project_id: project_id.map(str::to_string),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_project_s_account_is_said_in_the_callback_s_address() {
        assert_eq!(
            with_provider_config(
                "https://x/notification/sms/status-callback/1/t#rc=3&rp=ct,5xx",
                true
            ),
            "https://x/notification/sms/status-callback/1/t?providerConfig=project#rc=3&rp=ct,5xx"
        );
        assert_eq!(
            with_provider_config("https://x/cb?kind=sms", true),
            "https://x/cb?kind=sms&providerConfig=project"
        );
        assert_eq!(with_provider_config("https://x/cb", false), "https://x/cb");
        assert_eq!(
            provider_config_of_query(Some("providerConfig=project")),
            DeliveryConfig::Project
        );
        assert_eq!(
            provider_config_of_query(Some("a=1&providerConfig=project")),
            DeliveryConfig::Project
        );
        assert_eq!(
            provider_config_of_query(Some("providerConfig=server")),
            DeliveryConfig::Server
        );
        assert_eq!(provider_config_of_query(None), DeliveryConfig::Server);
    }

    #[test]
    fn a_final_status_is_read_as_the_counts_name_it() {
        assert_eq!(
            sms_delivery_status(Some("Delivered")),
            Some(DeliveryStatus::Delivered)
        );
        assert_eq!(
            sms_delivery_status(Some("Failed")),
            Some(DeliveryStatus::Failed)
        );
        assert_eq!(sms_delivery_status(Some("Sent")), None);
        assert_eq!(sms_delivery_status(None), None);
        assert_eq!(
            call_delivery_status("Success"),
            Some(DeliveryStatus::Answered)
        );
        assert_eq!(
            call_delivery_status("Voicemail"),
            Some(DeliveryStatus::Answered)
        );
        assert_eq!(
            call_delivery_status("Busy"),
            Some(DeliveryStatus::NotAnswered)
        );
        assert_eq!(
            call_delivery_status("Missed Call"),
            Some(DeliveryStatus::NotAnswered)
        );
        assert_eq!(call_delivery_status("Error"), Some(DeliveryStatus::Failed));
        assert_eq!(call_delivery_status("Calling"), None);
    }

    #[test]
    fn a_whatsapp_message_s_final_status_is_counted_once() {
        assert_eq!(
            whatsapp_delivery_status(Some(WhatsAppDeliveryStatus::Read)),
            Some(DeliveryStatus::Delivered)
        );
        assert_eq!(
            whatsapp_delivery_status(Some(WhatsAppDeliveryStatus::Failed)),
            Some(DeliveryStatus::Failed)
        );
        assert_eq!(
            whatsapp_delivery_status(Some(WhatsAppDeliveryStatus::Sent)),
            None
        );
        assert_eq!(whatsapp_delivery_status(None), None);
    }

    #[test]
    fn a_bounce_s_reply_code_is_its_reason_never_an_address_s_digits() {
        assert_eq!(
            smtp_reply_code("550 5.1.1 The email account does not exist"),
            Some("550")
        );
        assert_eq!(smtp_reply_code("smtp; 552 mailbox full"), Some("552"));
        assert_eq!(smtp_reply_code("5.1.1"), None);
        assert_eq!(smtp_reply_code("host 10.250.1.2"), None);
        assert_eq!(smtp_reply_code("user5501@example.com"), None);
        assert_eq!(
            bounce_reason(Some("5.1.1"), Some("550 5.1.1 no such user")).as_deref(),
            Some("smtp:550")
        );
        assert_eq!(bounce_reason(None, Some("no code here")), None);
        assert_eq!(
            twilio_reason(Some("30003")).as_deref(),
            Some("twilio:30003")
        );
        assert_eq!(twilio_reason(Some("")), None);
    }
}
