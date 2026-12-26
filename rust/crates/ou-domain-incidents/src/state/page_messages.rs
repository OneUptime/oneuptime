//! The messages that the pages of a run sent, as the result of a test page shows them.

use crate::escalation::{
    ExecutionLogTimelineRecord, UserOnCallLogRecord, UserOnCallLogTimelineRecord,
};
use crate::paging_feed::channels::{OnCallPageChannel, ON_CALL_PAGE_CHANNELS};
use chrono::{DateTime, Utc};
use serde::Deserialize;

/// One message of a run's pages.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageMessage {
    /// Its id.
    pub id: String,
    /// Whom it is for.
    pub user_id: String,
    /// The line of the run that paged them.
    pub line_id: Option<String>,
    /// What it goes by; none for one that names no method.
    pub channel: Option<OnCallPageChannel>,
    /// Where it goes: the address, the number or the name of its method, while that is there.
    pub address: Option<String>,
    /// Where it stands: `"Sending"`, `"Sent"`, `"Error"`.
    pub status: String,
    /// What it says of that.
    pub status_message: Option<String>,
    /// What the log of its SMS, its call or its WhatsApp message says: the latest.
    pub log: Option<PageMessageLog>,
    /// When its person acknowledged the page from it.
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// When it was written.
    pub created_at: DateTime<Utc>,
}

/// What the log of a message says of it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PageMessageLog {
    /// Its status: `"Delivered"`, `"Busy"`.
    pub status: String,
    /// What it says of that.
    pub status_message: Option<String>,
    /// Why it failed: the provider's code.
    pub error_code: Option<String>,
}

impl PageMessage {
    /// `messages`, those of a run, for a store that does not keep which line of
    /// the run each was sent for: the latest one that paged its person on the level of their
    /// page.
    pub(super) fn of_run(
        lines: &[ExecutionLogTimelineRecord],
        pages: &[UserOnCallLogRecord],
        messages: Vec<UserOnCallLogTimelineRecord>,
    ) -> Vec<Self> {
        let mut of_run: Vec<Self> = messages
            .into_iter()
            .map(|message| {
                let page = pages
                    .iter()
                    .find(|page| page.id.eq_ignore_ascii_case(&message.user_on_call_log_id));
                let line = lines.iter().rev().find(|line| {
                    let level = page.and_then(|page| page.escalation_rule_id.as_ref());
                    line.alerted_user_id.as_ref() == Some(&message.user_id)
                        && line.escalation_rule_id.as_ref() == level
                        && line.created_at <= message.created_at
                });
                Self {
                    line_id: line.map(|line| line.id.clone()),
                    channel: channel_named(&message.channel),
                    address: None,
                    log: None,
                    id: message.id,
                    user_id: message.user_id,
                    status: message.status,
                    status_message: Some(message.status_message),
                    acknowledged_at: message.acknowledged_at,
                    created_at: message.created_at,
                }
            })
            .collect();
        of_run.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));
        of_run
    }
}

/// The channel a message's record calls `name`: "MicrosoftTeams".
fn channel_named(name: &str) -> Option<OnCallPageChannel> {
    ON_CALL_PAGE_CHANNELS
        .iter()
        .find(|info| info.value.replace(' ', "") == name.replace(' ', ""))
        .map(|info| info.channel)
}
