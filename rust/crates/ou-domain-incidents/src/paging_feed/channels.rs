//! How a page reaches somebody, and how they answer it (Node's
//! `Types/OnCallDutyPolicy/OnCallPageChannel.ts`).
//!
//! A page reaches a person through their own On-Call Rules: an email and a push now, an SMS
//! after five minutes, a call after ten. Each notification that goes out is a row of their
//! on-call timeline (`UserOnCallLogTimeline`), and which channel it went out by is which of the
//! row's notification method columns is set. The person answers the page from one of those
//! notifications, and the row they answered from says so: it is acknowledged, or it is the one
//! they escalated the page from.
//!
//! A notification on its way is not one that went out (#13776): one written "Sending" is handed
//! to its sender, and only its provider's answer says whether it went out ("Sent") or not
//! ("Error"). So where OneUptime says who a page reached - the step's Notified Via - a
//! notification counts once it went out ([`is_out`]); the feed's entries are written as the
//! notifications are handed over, and name every channel on its way too
//! ([`is_out_or_sending`]).

use crate::live_notifications::waits_for_its_next_try;
use chrono::{DateTime, Utc};
use ou_notifications::held_messages::SENT_IN_SUMMARY;
use serde::{Deserialize, Serialize};

/// A channel a page goes out by (`OnCallPageChannel`), in Node's words, which the step's
/// `notificationChannels` keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OnCallPageChannel {
    /// A phone call.
    Call,
    /// An SMS.
    #[serde(rename = "SMS")]
    Sms,
    /// A WhatsApp message.
    WhatsApp,
    /// A Telegram message.
    Telegram,
    /// A push notification.
    Push,
    /// An email.
    Email,
    /// A Slack message.
    Slack,
    /// A Microsoft Teams message.
    #[serde(rename = "Microsoft Teams")]
    MicrosoftTeams,
    /// A Mattermost message.
    Mattermost,
    /// A webhook.
    Webhook,
    /// The Enterprise Edition's custom channel.
    #[serde(rename = "Custom Channel")]
    CustomChannel,
}

/// One channel: what it is, the column of a notification set when it went out by it, what a
/// sentence of the feed calls it, and what the run's chat message calls it
/// (`OnCallPageChannelInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OnCallPageChannelInfo {
    /// The channel.
    pub channel: OnCallPageChannel,
    /// Its column on a notification (`userCallId`).
    pub field: &'static str,
    /// The table its methods are kept in.
    pub table: &'static str,
    /// The column of that table that says where a method goes: its address, its number or its
    /// name.
    pub address: &'static str,
    /// What a sentence of the feed calls it ("phone call").
    pub name: &'static str,
    /// What the run's chat message calls it ("call").
    pub short_name: &'static str,
    /// Its value, as the step's `notificationChannels` and the API hold it ("Call").
    pub value: &'static str,
}

/// Every channel, in the order a list names them: the ones that wake somebody up first
/// (`ON_CALL_PAGE_CHANNELS`).
pub const ON_CALL_PAGE_CHANNELS: [OnCallPageChannelInfo; 11] = [
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Call,
        field: "userCallId",
        table: "UserCall",
        address: "phone",
        name: "phone call",
        short_name: "call",
        value: "Call",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Sms,
        field: "userSmsId",
        table: "UserSMS",
        address: "phone",
        name: "SMS",
        short_name: "SMS",
        value: "SMS",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::WhatsApp,
        field: "userWhatsAppId",
        table: "UserWhatsApp",
        address: "phone",
        name: "WhatsApp",
        short_name: "WhatsApp",
        value: "WhatsApp",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Telegram,
        field: "userTelegramId",
        table: "UserTelegram",
        address: "telegramUserHandle",
        name: "Telegram",
        short_name: "Telegram",
        value: "Telegram",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Push,
        field: "userPushId",
        table: "UserPush",
        address: "deviceName",
        name: "push notification",
        short_name: "push",
        value: "Push",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Email,
        field: "userEmailId",
        table: "UserEmail",
        address: "email",
        name: "email",
        short_name: "email",
        value: "Email",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Slack,
        field: "userSlackId",
        table: "UserSlack",
        address: "slackUserName",
        name: "Slack",
        short_name: "Slack",
        value: "Slack",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::MicrosoftTeams,
        field: "userMicrosoftTeamsId",
        table: "UserMicrosoftTeams",
        address: "microsoftTeamsUserName",
        name: "Microsoft Teams",
        short_name: "Microsoft Teams",
        value: "Microsoft Teams",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Mattermost,
        field: "userMattermostId",
        table: "UserMattermost",
        address: "mattermostUserName",
        name: "Mattermost",
        short_name: "Mattermost",
        value: "Mattermost",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::Webhook,
        field: "userWebhookId",
        table: "UserWebhook",
        address: "name",
        name: "webhook",
        short_name: "webhook",
        value: "Webhook",
    },
    OnCallPageChannelInfo {
        channel: OnCallPageChannel::CustomChannel,
        field: "customNotificationChannelId",
        table: "CustomNotificationChannel",
        address: "name",
        name: "custom channel",
        short_name: "custom channel",
        value: "Custom Channel",
    },
];

/// The notification method columns of a notification, in the list's order: the one set is the
/// channel it went out by.
pub const CHANNEL_COLUMNS: [&str; 11] = [
    "userCallId",
    "userSmsId",
    "userWhatsAppId",
    "userTelegramId",
    "userPushId",
    "userEmailId",
    "userSlackId",
    "userMicrosoftTeamsId",
    "userMattermostId",
    "userWebhookId",
    "customNotificationChannelId",
];

impl OnCallPageChannel {
    /// What it is in the list.
    pub fn info(self) -> &'static OnCallPageChannelInfo {
        let at = ON_CALL_PAGE_CHANNELS
            .iter()
            .position(|info| info.channel == self)
            .unwrap_or_default();
        &ON_CALL_PAGE_CHANNELS[at]
    }

    /// What a sentence of the feed calls it: "phone call" (`getOnCallPageChannelName`).
    pub fn name(self) -> &'static str {
        self.info().name
    }

    /// What the run's chat message calls it: "call" (`getOnCallPageChannelShortName`).
    pub fn short_name(self) -> &'static str {
        self.info().short_name
    }

    /// Its value, as a step's `notificationChannels` holds it: "Call".
    pub fn as_str(self) -> &'static str {
        self.info().value
    }

    /// The channel `value` names, as a step's `notificationChannels` holds it.
    pub fn from_value(value: &str) -> Option<Self> {
        ON_CALL_PAGE_CHANNELS
            .iter()
            .find(|info| info.value == value)
            .map(|info| info.channel)
    }
}

/// One notification of a page (`OnCallPageNotification`): its channels, where it stands, and
/// its answer.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OnCallPageNotification {
    /// Its id, lower case.
    pub id: String,
    /// Its status (`UserNotificationStatus`), as written.
    pub status: Option<String>,
    /// What it says of how it went.
    pub status_message: Option<String>,
    /// Whether the person acknowledged the page from it.
    pub is_acknowledged: bool,
    /// When they did.
    pub acknowledged_at: Option<DateTime<Utc>>,
    /// When it was written.
    pub created_at: Option<DateTime<Utc>>,
    /// The channels its method columns name, in the list's order
    /// ([`channels_of_columns`]).
    pub channels: Vec<OnCallPageChannel>,
}

/// The channels of a notification whose method columns `is_set` says are set, in the list's
/// order (`getOnCallPageChannelsOf`): one, as every notification method is a rule of its own;
/// a rule written through the API can name two, and its one row then names both.
pub fn channels_of_columns(is_set: impl Fn(&str) -> bool) -> Vec<OnCallPageChannel> {
    ON_CALL_PAGE_CHANNELS
        .iter()
        .filter(|info| is_set(info.field))
        .map(|info| info.channel)
        .collect()
}

/// Channels as a list names them: each once, in the list's order (`sortOnCallPageChannels`).
pub fn sort_channels(channels: &[OnCallPageChannel]) -> Vec<OnCallPageChannel> {
    ON_CALL_PAGE_CHANNELS
        .iter()
        .filter(|info| channels.contains(&info.channel))
        .map(|info| info.channel)
        .collect()
}

/// Whether a notification went out to its person (`isOnCallPageNotificationOut`): its provider
/// took it, or the summary that stands for it, the person answered it, or it is a call that rang
/// and was not picked up. Not one still on its way or held, nor one that failed or was skipped.
pub fn is_out(status: Option<&str>) -> bool {
    matches!(
        status,
        Some("Sent" | SENT_IN_SUMMARY | "Acknowledged" | "Passed On" | "Not Answered")
    )
}

/// Whether a notification went out, or is on its way to its person
/// (`isOnCallPageNotificationOutOrSending`).
pub fn is_out_or_sending(status: Option<&str>) -> bool {
    status == Some("Sending") || is_out(status)
}

/// The channels that ring, and so can be picked up or not (`ON_CALL_PAGE_RINGING_CHANNELS`).
pub const RINGING_CHANNELS: [OnCallPageChannel; 1] = [OnCallPageChannel::Call];

/// The channels of the notifications whose status `is_counted`, each once.
fn channels_where(
    notifications: &[OnCallPageNotification],
    is_counted: fn(Option<&str>) -> bool,
) -> Vec<OnCallPageChannel> {
    let channels: Vec<OnCallPageChannel> = notifications
        .iter()
        .filter(|notification| is_counted(notification.status.as_deref()))
        .flat_map(|notification| notification.channels.iter().copied())
        .collect();
    sort_channels(&channels)
}

/// The channels a page went out to its person by: every notification of it that went out,
/// each channel once - the step's Notified Via (`getOnCallPageChannelsOut`).
pub fn channels_out(notifications: &[OnCallPageNotification]) -> Vec<OnCallPageChannel> {
    channels_where(notifications, is_out)
}

/// The channels a page is paging its person by: every notification of it on its way or out,
/// each channel once (`getOnCallPageChannelsOutOrSending`).
pub fn channels_out_or_sending(notifications: &[OnCallPageNotification]) -> Vec<OnCallPageChannel> {
    channels_where(notifications, is_out_or_sending)
}

/// A moment of a notification, as a number to order by; 0 when it has none (`getTime`).
fn time_of(at: Option<DateTime<Utc>>) -> i64 {
    at.map_or(0, |at| at.timestamp_millis())
}

/// How the person answered their page (`getOnCallPageAnsweredChannels`'s `answer`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageAnswer {
    /// They acknowledged it.
    Acknowledged,
    /// They escalated it.
    Escalated,
}

/// The channel the person answered their page from (`getOnCallPageAnsweredChannels`): the
/// notification they acknowledged it from - the latest, should there be two - or, for a page
/// they escalated, the one they escalated it from. Empty when they answered some other way.
pub fn answered_channels(
    notifications: &[OnCallPageNotification],
    answer: PageAnswer,
) -> Vec<OnCallPageChannel> {
    let mut latest: Option<&OnCallPageNotification> = None;
    for notification in notifications.iter().filter(|notification| match answer {
        PageAnswer::Acknowledged => notification.is_acknowledged,
        PageAnswer::Escalated => notification.status.as_deref() == Some("Passed On"),
    }) {
        let is_later = latest.is_none_or(|latest| {
            time_of(notification.acknowledged_at.or(notification.created_at))
                >= time_of(latest.acknowledged_at.or(latest.created_at))
        });
        if is_later {
            latest = Some(notification);
        }
    }
    latest
        .map(|notification| notification.channels.clone())
        .unwrap_or_default()
}

/// A notification of a page that the record's feed tells of after the page's own entry
/// (`OnCallPageNotificationEvent`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnCallPageNotificationEvent {
    /// It was handed to its sender after the page's own entry was written: a later rule of the
    /// person's own On-Call Rules, or a summary of messages that were held.
    SentLater,
    /// It could not be sent.
    Failed,
    /// A call that rang and was not picked up.
    NotAnswered,
}

/// How a call a machine answered ended (`CallOutcomeLine`), as its line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallOutcomeLine {
    /// Somebody answered it.
    Answered,
    /// It rang out.
    RangOut,
    /// The line was busy, or the call was declined.
    Busy,
    /// It could not be connected.
    NotConnected,
    /// Voicemail answered it, and a message was left.
    VoicemailMessageLeft,
    /// Voicemail answered it, and no message was left.
    VoicemailNoMessage,
    /// Voicemail answered it, and nobody said whether a message was left.
    Voicemail,
    /// A fax machine answered it.
    Fax,
}

/// What the feed says of one notification told of after the page's own entry
/// (`OnCallPageNotificationNews`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnCallPageNotificationNews {
    /// What happened to it.
    pub event: OnCallPageNotificationEvent,
    /// The channels it is news by: the ones the feed has not told of yet.
    pub channels: Vec<OnCallPageChannel>,
    /// Sent later: the feed told of another notification of the page before it, so it pages
    /// them "again".
    pub is_paged_before: bool,
    /// A call not answered that a machine answered.
    pub call_outcome: Option<CallOutcomeLine>,
}

/// Whether two notifications are the same one (`isSameNotification`).
fn is_same(a: &OnCallPageNotification, b: &OnCallPageNotification) -> bool {
    std::ptr::eq(a, b) || (!a.id.is_empty() && a.id == b.id)
}

/// Whether a notification of a page came before another (`isNotificationBefore`): the one
/// written first - or, written in the same instant, the one first by id.
fn is_before(a: &OnCallPageNotification, b: &OnCallPageNotification) -> bool {
    let (time_a, time_b) = (time_of(a.created_at), time_of(b.created_at));
    if time_a != time_b {
        return time_a < time_b;
    }
    a.id < b.id
}

/// Whether a notification before this one was told of the way this one is (`isToldAs`). One that
/// waits for its next try was told of when the one before failed.
fn is_told_as(event: OnCallPageNotificationEvent, before: &OnCallPageNotification) -> bool {
    let status = before.status.as_deref();
    match event {
        OnCallPageNotificationEvent::Failed => {
            status == Some("Error")
                || waits_for_its_next_try(status, before.status_message.as_deref())
        }
        OnCallPageNotificationEvent::NotAnswered => status == Some("Not Answered"),
        OnCallPageNotificationEvent::SentLater => is_out_or_sending(status),
    }
}

/// What a notification of a page adds to the record's feed after the page's own entry - or
/// none, when it adds nothing (`getOnCallPageNotificationNews`). Each channel is told of once a
/// page, and so is each failure, and a call not answered - which is told of by its ringing
/// channel only. `notifications` are all of the page's, this one among them or not.
pub fn notification_news(
    event: OnCallPageNotificationEvent,
    notification: &OnCallPageNotification,
    notifications: &[OnCallPageNotification],
) -> Option<OnCallPageNotificationNews> {
    let before: Vec<&OnCallPageNotification> = notifications
        .iter()
        .filter(|other| !is_same(other, notification) && is_before(other, notification))
        .collect();
    let told: Vec<OnCallPageChannel> = before
        .iter()
        .filter(|other| is_told_as(event, other))
        .flat_map(|other| other.channels.iter().copied())
        .collect();
    let channels: Vec<OnCallPageChannel> = notification
        .channels
        .iter()
        .copied()
        .filter(|channel| {
            event != OnCallPageNotificationEvent::NotAnswered || RINGING_CHANNELS.contains(channel)
        })
        .filter(|channel| !told.contains(channel))
        .collect();
    if channels.is_empty() {
        return None;
    }
    Some(OnCallPageNotificationNews {
        event,
        channels,
        is_paged_before: event == OnCallPageNotificationEvent::SentLater
            && before
                .iter()
                .any(|other| is_out_or_sending(other.status.as_deref())),
        call_outcome: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use ou_notifications::held_messages::HELD;

    fn at(second: u32) -> Option<DateTime<Utc>> {
        Utc.with_ymd_and_hms(2026, 12, 16, 10, 0, second).single()
    }

    fn sent(
        id: &str,
        status: &str,
        second: u32,
        channels: &[OnCallPageChannel],
    ) -> OnCallPageNotification {
        OnCallPageNotification {
            id: id.to_string(),
            status: Some(status.to_string()),
            created_at: at(second),
            channels: channels.to_vec(),
            ..OnCallPageNotification::default()
        }
    }

    #[test]
    fn a_notification_names_the_channels_of_its_columns_in_the_list_s_order() {
        let set = ["userEmailId", "userCallId"];
        assert_eq!(
            channels_of_columns(|column| set.contains(&column)),
            vec![OnCallPageChannel::Call, OnCallPageChannel::Email]
        );
        assert_eq!(channels_of_columns(|_| false), Vec::new());
        assert_eq!(OnCallPageChannel::Call.name(), "phone call");
        assert_eq!(OnCallPageChannel::Push.short_name(), "push");
        assert_eq!(
            OnCallPageChannel::from_value("Microsoft Teams"),
            Some(OnCallPageChannel::MicrosoftTeams)
        );
        assert_eq!(OnCallPageChannel::CustomChannel.as_str(), "Custom Channel");
    }

    #[test]
    fn a_page_went_out_by_what_its_providers_took_and_pages_by_what_is_on_its_way() {
        let notifications = [
            sent("a", "Sent", 1, &[OnCallPageChannel::Email]),
            sent("b", "Sending", 2, &[OnCallPageChannel::Sms]),
            sent("c", "Error", 3, &[OnCallPageChannel::Push]),
            sent("d", "Not Answered", 4, &[OnCallPageChannel::Call]),
            sent("e", "Skipped", 5, &[OnCallPageChannel::WhatsApp]),
        ];
        assert_eq!(
            channels_out(&notifications),
            vec![OnCallPageChannel::Call, OnCallPageChannel::Email]
        );
        assert_eq!(
            channels_out_or_sending(&notifications),
            vec![
                OnCallPageChannel::Call,
                OnCallPageChannel::Sms,
                OnCallPageChannel::Email
            ]
        );
    }

    /// While an SMS or a call is held it went nowhere, and nothing is on its way: the summary that
    /// stands for it is what goes out.
    #[test]
    fn a_page_that_was_held_went_out_with_its_summary() {
        let held = [sent("a", HELD, 1, &[OnCallPageChannel::Sms])];
        assert_eq!(channels_out_or_sending(&held), Vec::new());
        let summed_up = [sent("a", SENT_IN_SUMMARY, 1, &[OnCallPageChannel::Sms])];
        assert_eq!(channels_out(&summed_up), vec![OnCallPageChannel::Sms]);
    }

    #[test]
    fn an_answer_names_the_latest_notification_it_came_from() {
        let mut first = sent("a", "Acknowledged", 1, &[OnCallPageChannel::Sms]);
        first.is_acknowledged = true;
        first.acknowledged_at = at(10);
        let mut second = sent("b", "Acknowledged", 2, &[OnCallPageChannel::Call]);
        second.is_acknowledged = true;
        second.acknowledged_at = at(20);
        let escalated = sent("c", "Passed On", 3, &[OnCallPageChannel::Push]);
        let notifications = [first, second, escalated];
        assert_eq!(
            answered_channels(&notifications, PageAnswer::Acknowledged),
            vec![OnCallPageChannel::Call]
        );
        assert_eq!(
            answered_channels(&notifications, PageAnswer::Escalated),
            vec![OnCallPageChannel::Push]
        );
        assert_eq!(answered_channels(&[], PageAnswer::Escalated), Vec::new());
    }

    #[test]
    fn each_channel_is_news_once_a_page() {
        let email = sent("a", "Sent", 1, &[OnCallPageChannel::Email]);
        let call = sent("b", "Sending", 2, &[OnCallPageChannel::Call]);
        let again = sent("c", "Sending", 3, &[OnCallPageChannel::Call]);
        let notifications = [email.clone(), call.clone(), again.clone()];
        let news = notification_news(
            OnCallPageNotificationEvent::SentLater,
            &call,
            &notifications,
        );
        assert_eq!(
            news,
            Some(OnCallPageNotificationNews {
                event: OnCallPageNotificationEvent::SentLater,
                channels: vec![OnCallPageChannel::Call],
                is_paged_before: true,
                call_outcome: None,
            })
        );
        assert_eq!(
            notification_news(
                OnCallPageNotificationEvent::SentLater,
                &again,
                &notifications
            ),
            None
        );
        let first = notification_news(
            OnCallPageNotificationEvent::SentLater,
            &email,
            &notifications,
        );
        assert_eq!(first.map(|news| news.is_paged_before), Some(false));
    }

    #[test]
    fn a_failure_and_a_call_not_answered_are_news_once_and_by_what_rings() {
        let failed = sent("a", "Error", 1, &[OnCallPageChannel::Push]);
        let failed_again = sent("b", "Error", 2, &[OnCallPageChannel::Push]);
        let notifications = [failed.clone(), failed_again.clone()];
        assert!(
            notification_news(OnCallPageNotificationEvent::Failed, &failed, &notifications)
                .is_some()
        );
        assert!(notification_news(
            OnCallPageNotificationEvent::Failed,
            &failed_again,
            &notifications
        )
        .is_none());
        let both = sent(
            "c",
            "Not Answered",
            3,
            &[OnCallPageChannel::Call, OnCallPageChannel::Sms],
        );
        assert_eq!(
            notification_news(
                OnCallPageNotificationEvent::NotAnswered,
                &both,
                std::slice::from_ref(&both)
            )
            .map(|news| news.channels),
            Some(vec![OnCallPageChannel::Call])
        );
        let sms = sent("d", "Not Answered", 4, &[OnCallPageChannel::Sms]);
        assert!(notification_news(
            OnCallPageNotificationEvent::NotAnswered,
            &sms,
            std::slice::from_ref(&sms)
        )
        .is_none());
    }

    #[test]
    fn notifications_written_in_one_instant_are_ordered_by_id() {
        let first = sent("a", "Sending", 1, &[OnCallPageChannel::Email]);
        let second = sent("b", "Sending", 1, &[OnCallPageChannel::Email]);
        let notifications = [second.clone(), first.clone()];
        assert!(notification_news(
            OnCallPageNotificationEvent::SentLater,
            &first,
            &notifications
        )
        .is_some());
        assert!(notification_news(
            OnCallPageNotificationEvent::SentLater,
            &second,
            &notifications
        )
        .is_none());
    }

    /// A result names a channel as the feed does.
    #[test]
    fn a_channel_is_written_and_read_by_its_value() {
        for info in &ON_CALL_PAGE_CHANNELS {
            let written = serde_json::json!(info.channel);
            assert_eq!(written, info.value);
            let read = serde_json::from_value::<OnCallPageChannel>(written);
            assert_eq!(read.ok(), Some(info.channel));
        }
    }
}
