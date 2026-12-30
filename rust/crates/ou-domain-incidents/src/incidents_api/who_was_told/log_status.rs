//! What a log's status says of the notification it is about, for all eight logs: placed as the
//! Dashboard draws it (`NotificationLogStatus.ts`).

use crate::paging_feed::channels::CallOutcomeLine;
use crate::paging_feed::text::read_call_outcome;
use ou_notifications::held_messages::{HELD, SENT_IN_SUMMARY};
use serde::Serialize;

/// A log of notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum LogKind {
    Email,
    #[serde(rename = "SMS")]
    Sms,
    Call,
    Push,
    WhatsApp,
    Telegram,
    Webhook,
    /// The messages in Slack, Microsoft Teams and other workspaces.
    Workspace,
}

/// Where a notification stands (`OnCallTestPageDeliveryStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum Delivery {
    /// Handed over, and nothing has come back yet, or held for a summary.
    Sending,
    /// Its provider took it, or the summary that told of it.
    Sent,
    /// It reached them.
    Delivered,
    /// Their phone rang, and none of them picked up.
    #[serde(rename = "Not Answered")]
    NotAnswered,
    /// It did not go out, or did not arrive.
    Failed,
}

/// What a log's message says that changes what its status means (`NotificationLogStatusLine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) enum StatusLine {
    /// The server's own SMS and call gateway took it, which says nothing after that.
    SentToGateway,
    /// Somebody picked up.
    Answered,
}

impl LogKind {
    pub(crate) const ALL: [Self; 8] = [
        Self::Email,
        Self::Sms,
        Self::Call,
        Self::Push,
        Self::WhatsApp,
        Self::Telegram,
        Self::Webhook,
        Self::Workspace,
    ];
}

impl Delivery {
    /// Where the notification stands whose log has `status`. A status that is not one of the
    /// log's has failed: nobody is said to be told who may not be.
    pub(crate) fn of(kind: LogKind, status: &str, line: Option<StatusLine>) -> Self {
        use LogKind::{Call, Email, Sms, Telegram, WhatsApp};
        match (kind, status) {
            (Sms, "Sending") | (Sms | Call, HELD) | (WhatsApp | Telegram, "Queued") => {
                Self::Sending
            }
            (Call, "Success") if line == Some(StatusLine::Answered) => Self::Delivered,
            (Email | Sms | WhatsApp | Telegram, "Delivered") | (WhatsApp | Telegram, "Read") => {
                Self::Delivered
            }
            (Call, "Missed Call" | "Busy" | "Voicemail") => Self::NotAnswered,
            (_, "Success")
            | (Sms | WhatsApp | Telegram, "Sent")
            | (Sms | Call, SENT_IN_SUMMARY)
            | (Call, "Calling")
            | (WhatsApp, "Warning")
            | (Email, "Marked as Spam") => Self::Sent,
            _ => Self::Failed,
        }
    }

    /// Whether it went out. A call that nobody answered did.
    pub(crate) fn is_out(self) -> bool {
        matches!(self, Self::Sent | Self::Delivered | Self::NotAnswered)
    }
}

impl StatusLine {
    /// What `message` says of the `status` beside it.
    pub(crate) fn of(kind: LogKind, status: &str, message: Option<&str>) -> Option<Self> {
        let is_call = (kind, status) == (LogKind::Call, "Success");
        if is_call && read_call_outcome(message) == Some(CallOutcomeLine::Answered) {
            return Some(Self::Answered);
        }
        let ends_at_the_gateway = is_call || (kind, status) == (LogKind::Sms, "Sent");
        (ends_at_the_gateway && is_sent_to_gateway(message)).then_some(Self::SentToGateway)
    }
}

/// "Sent to the SMS and call gateway (HTTP 200)."
fn is_sent_to_gateway(message: Option<&str>) -> bool {
    let code = message.and_then(|message| {
        let taken = message.trim().strip_suffix(").")?;
        taken.strip_prefix("Sent to the SMS and call gateway (HTTP ")
    });
    code.is_some_and(|code| code.len() == 3 && code.bytes().all(|digit| digit.is_ascii_digit()))
}
