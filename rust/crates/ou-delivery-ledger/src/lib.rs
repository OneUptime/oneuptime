//! Every message OneUptime sends, counted in the server's cache for OneUptime Health >
//! Delivery and Admin Health (#12948): the Node release's
//! `NotificationDeliveryLedger`, its `NotificationDeliveryReason`, and the
//! counting half of its `NotificationDeliveryMetrics`.
//!
//! Every sender counts what it sends through [`dispatch`] - sent, failed,
//! deliberately not sent, and how its provider said later that it ended -
//! and the paging engine every on-call policy run that never started. Each
//! is counted whether or not OneUptime sends its own telemetry anywhere, by
//! channel, whose settings sent it (the server's or a project's own account),
//! whether it was an on-call page, how it went and why it failed, as a code of
//! a bounded set ([`reason`]): never a project's name, a person, a phone
//! number or an address. A project's id is kept apart, among the projects a
//! failure affects, and nowhere else.
//!
//! The counts live in the keys and fields the Node release kept ([`ledger`]),
//! so what a Node release counted is read too. This crate sits below every
//! sender (`ou-notifications`, `ou-workers`, the domains) and below what reads
//! the counts (`ou-admin`'s Delivery page and findings).
//!
//! A count never fails or slows a send: nothing waits for it, and one that
//! cannot be written is dropped and said at debug only.

pub mod dispatch;
pub mod ledger;
pub mod provider;
pub mod reason;
pub mod timing;

pub use dispatch::{
    as_last_attempt, count_complaint, count_delivery, count_failed_before_send, count_not_sent,
    count_policy_run_not_started, is_last_attempt, DeliveryDispatch, DeliveryReport,
    DeliveryStatus,
};
pub use ledger::{
    install, installed, record, DeliveryLedger, HourCount, LedgerRead, LedgerRecord, MinuteCount,
    ProjectsRead, LEDGER_KEYS_START,
};
pub use provider::{CustomChannelIdentity, DeliveryDestination, DeliveryProvider};

/// One minute, in milliseconds.
pub const MINUTE_MS: i64 = 60 * 1000;
/// One hour, in milliseconds.
pub const HOUR_MS: i64 = 60 * MINUTE_MS;
/// One day, in milliseconds.
pub const DAY_MS: i64 = 24 * HOUR_MS;

/// The separator of a count's field in Valkey.
const FIELD_SEPARATOR: char = '|';

/// The way a message went (`NotificationDeliveryLedgerChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeliveryChannel {
    Email,
    Sms,
    Call,
    WhatsApp,
    Telegram,
    Push,
    Webhook,
    Slack,
    MicrosoftTeams,
    Mattermost,
    Matrix,
    CustomChannel,
    /// No channel: an on-call policy's run that never started, so it paged nobody.
    OnCallPolicy,
}

/// Each channel, as a count's field writes it and as a finding names it
/// (`NOTIFICATION_DELIVERY_CHANNEL_NAMES`).
const CHANNELS: [(DeliveryChannel, &str, &str); 13] = [
    (DeliveryChannel::Email, "email", "Email"),
    (DeliveryChannel::Sms, "sms", "SMS"),
    (DeliveryChannel::Call, "call", "Phone call"),
    (DeliveryChannel::WhatsApp, "whatsapp", "WhatsApp"),
    (DeliveryChannel::Telegram, "telegram", "Telegram"),
    (DeliveryChannel::Push, "push", "Push notification"),
    (DeliveryChannel::Webhook, "webhook", "Webhook"),
    (DeliveryChannel::Slack, "slack", "Slack"),
    (
        DeliveryChannel::MicrosoftTeams,
        "microsoft_teams",
        "Microsoft Teams",
    ),
    (DeliveryChannel::Mattermost, "mattermost", "Mattermost"),
    (DeliveryChannel::Matrix, "matrix", "Matrix"),
    (
        DeliveryChannel::CustomChannel,
        "custom_channel",
        "Custom channel",
    ),
    (
        DeliveryChannel::OnCallPolicy,
        "on_call_policy",
        "On-call policy",
    ),
];

/// The channels a message goes by, in the order the Delivery page lists them
/// (`NOTIFICATION_DELIVERY_CHANNELS`): every one but an on-call policy's run.
pub const NOTIFICATION_DELIVERY_CHANNELS: [DeliveryChannel; 12] = [
    DeliveryChannel::Email,
    DeliveryChannel::Sms,
    DeliveryChannel::Call,
    DeliveryChannel::Push,
    DeliveryChannel::WhatsApp,
    DeliveryChannel::Telegram,
    DeliveryChannel::Slack,
    DeliveryChannel::MicrosoftTeams,
    DeliveryChannel::Mattermost,
    DeliveryChannel::Matrix,
    DeliveryChannel::Webhook,
    DeliveryChannel::CustomChannel,
];

impl DeliveryChannel {
    /// As a count's field writes it, and as the Delivery page reads it: "sms".
    pub fn as_str(self) -> &'static str {
        CHANNELS
            .iter()
            .find(|(channel, _, _)| *channel == self)
            .map_or("", |(_, text, _)| *text)
    }

    /// Its name, as a finding says it (`NOTIFICATION_DELIVERY_CHANNEL_NAMES`).
    pub fn name(self) -> &'static str {
        CHANNELS
            .iter()
            .find(|(channel, _, _)| *channel == self)
            .map_or("", |(_, _, name)| *name)
    }

    /// A channel as a count's field writes it, or `None` for one it never does.
    pub fn parse(text: &str) -> Option<Self> {
        CHANNELS
            .iter()
            .find(|(_, known, _)| *known == text)
            .map(|(channel, _, _)| *channel)
    }

    /// Where it stands in the Delivery page's order (`NOTIFICATION_DELIVERY_CHANNELS`):
    /// an on-call policy's run, which the page lists apart, after every channel.
    pub fn page_order(self) -> usize {
        NOTIFICATION_DELIVERY_CHANNELS
            .iter()
            .position(|channel| *channel == self)
            .unwrap_or(NOTIFICATION_DELIVERY_CHANNELS.len())
    }
}

/// Whose settings sent it (`NotificationDeliveryLedgerConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeliveryConfig {
    /// The server's own: Settings in the Admin Dashboard, or the server's own
    /// Expo token, gateway, bot and custom channels.
    Server,
    /// A project's own account: its Twilio account, its SMTP server, its
    /// workspace connection.
    Project,
}

impl DeliveryConfig {
    /// Both, in the order the Node release read them.
    pub const ALL: [DeliveryConfig; 2] = [DeliveryConfig::Server, DeliveryConfig::Project];

    /// As a count's field writes it, and as the Delivery page reads it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Project => "project",
        }
    }

    /// Settings as a count's field writes them, or `None`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "server" => Some(Self::Server),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

/// How it went (`NotificationDeliveryLedgerOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeliveryOutcome {
    /// The provider took it.
    Sent,
    /// The provider refused it, or was not reached.
    Failed,
    /// Deliberately not sent: the project's settings or balance.
    NotSent,
    /// The provider said later that it reached the phone.
    Delivered,
    /// The provider said later that it never did, or could not send it. An email that did not
    /// arrive has this only when it bounced: the bounce rate is the share of these.
    Undelivered,
    /// An email that its mail service took and then did not deliver, without a bounce: it did not
    /// send it, or stopped trying to.
    GivenUp,
    /// A call somebody, or their voicemail, picked up.
    Answered,
    /// A call that rang out, or was busy or declined.
    NotAnswered,
    /// An on-call policy's run that never started.
    NotStarted,
    /// An email its recipient marked as spam, as the mail service said later
    /// (#12950): it arrived, so it is neither a failure nor a delivery.
    Complained,
}

const OUTCOMES: [(DeliveryOutcome, &str); 10] = [
    (DeliveryOutcome::Sent, "sent"),
    (DeliveryOutcome::Failed, "failed"),
    (DeliveryOutcome::NotSent, "not_sent"),
    (DeliveryOutcome::Delivered, "delivered"),
    (DeliveryOutcome::Undelivered, "undelivered"),
    (DeliveryOutcome::GivenUp, "given_up"),
    (DeliveryOutcome::Answered, "answered"),
    (DeliveryOutcome::NotAnswered, "not_answered"),
    (DeliveryOutcome::NotStarted, "not_started"),
    (DeliveryOutcome::Complained, "complained"),
];

impl DeliveryOutcome {
    /// As a count's field writes it.
    pub fn as_str(self) -> &'static str {
        OUTCOMES
            .iter()
            .find(|(outcome, _)| *outcome == self)
            .map_or("", |(_, text)| *text)
    }

    /// An outcome as a count's field writes it, or `None`.
    pub fn parse(text: &str) -> Option<Self> {
        OUTCOMES
            .iter()
            .find(|(_, known)| *known == text)
            .map(|(outcome, _)| *outcome)
    }

    /// Failed, or never arrived: what a success rate takes off, and what a
    /// reason is kept for (`FAILURE_OUTCOMES`).
    pub fn is_failure(self) -> bool {
        matches!(self, Self::Failed | Self::Undelivered | Self::GivenUp)
    }
}

/// What one count is of (`NotificationDeliveryLedgerKey`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LedgerKey {
    pub channel: DeliveryChannel,
    pub config: DeliveryConfig,
    pub is_on_call_page: bool,
    pub outcome: DeliveryOutcome,
    /// Why it failed, as `"<source>:<code>"` ([`reason`]), or "" when nothing said.
    pub reason: String,
}

/// Whether a reason is "" or shaped as one (`isReasonShaped`):
/// `/^[a-z]+:[A-Za-z0-9_.-]{1,48}$/`. Which codes are kept is [`reason`]'s to say.
pub fn is_reason_shaped(reason: &str) -> bool {
    if reason.is_empty() {
        return true;
    }
    let Some((source, code)) = reason.split_once(':') else {
        return false;
    };
    !source.is_empty()
        && source.chars().all(|c| c.is_ascii_lowercase())
        && (1..=48).contains(&code.len())
        && code
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-'))
}

/// A reason as the Delivery page and the findings name it: "Twilio 20003",
/// "ECONNREFUSED" (`getReasonLabel`); "" for none.
pub fn reason_label(reason: &str) -> String {
    if reason.is_empty() || !is_reason_shaped(reason) {
        return String::new();
    }
    let (source, code) = reason.split_once(':').unwrap_or_default();
    let name = match source {
        "twilio" => "Twilio",
        "meta" => "Meta",
        "telegram" => "Telegram",
        "expo" => "Expo",
        "smtp" => "SMTP",
        "http" => "HTTP",
        "slack" => "Slack",
        _ => "",
    };
    if name.is_empty() {
        code.to_string()
    } else {
        format!("{name} {code}")
    }
}

impl LedgerKey {
    /// A count's field: its channel, settings, page, outcome and reason (`toField`).
    pub fn to_field(&self) -> String {
        [
            self.channel.as_str(),
            self.config.as_str(),
            if self.is_on_call_page { "1" } else { "0" },
            self.outcome.as_str(),
            self.reason.as_str(),
        ]
        .join("|")
    }

    /// A field read back, or `None` for one this release does not write (`parseField`).
    pub fn parse_field(field: &str) -> Option<Self> {
        let parts: Vec<&str> = field.split(FIELD_SEPARATOR).collect();
        let [channel, config, page, outcome, reason] = parts.as_slice() else {
            return None;
        };
        let is_on_call_page = match *page {
            "1" => true,
            "0" => false,
            _ => return None,
        };
        is_reason_shaped(reason).then_some(())?;
        Some(Self {
            channel: DeliveryChannel::parse(channel)?,
            config: DeliveryConfig::parse(config)?,
            is_on_call_page,
            outcome: DeliveryOutcome::parse(outcome)?,
            reason: (*reason).to_string(),
        })
    }
}

/// When the hour `ms` is in starts (`getHourStartMs`).
pub fn hour_start_ms(ms: i64) -> i64 {
    ms.div_euclid(HOUR_MS) * HOUR_MS
}

/// Where a window of `length_ms` ending at `now_ms` starts: the minute it
/// starts in, read whole (`getWindowStartMs`).
pub fn window_start_ms(now_ms: i64, length_ms: i64) -> i64 {
    (now_ms - length_ms).div_euclid(MINUTE_MS) * MINUTE_MS
}

/// The hours whose counts by the minute are read (`getMinuteHours`): this
/// hour, the one before it, and the one the last 24 hours start in - each once.
pub fn minute_hours(now_ms: i64) -> Vec<i64> {
    let this_hour = hour_start_ms(now_ms);
    let mut hours = vec![this_hour, this_hour - HOUR_MS];
    let day_start = hour_start_ms(window_start_ms(now_ms, DAY_MS));
    if !hours.contains(&day_start) {
        hours.push(day_start);
    }
    hours
}

/// The hours whose counts by the hour are read (`getDayHours`): the last 24,
/// this one's included, the oldest first.
pub fn day_hours(now_ms: i64) -> Vec<i64> {
    let this_hour = hour_start_ms(now_ms);
    (0..24)
        .rev()
        .map(|back| this_hour - back * HOUR_MS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(channel: DeliveryChannel, outcome: DeliveryOutcome, reason: &str) -> LedgerKey {
        LedgerKey {
            channel,
            config: DeliveryConfig::Server,
            is_on_call_page: true,
            outcome,
            reason: reason.to_string(),
        }
    }

    #[test]
    fn a_count_s_field_is_the_node_release_s_and_reads_back() {
        let key = page(
            DeliveryChannel::Sms,
            DeliveryOutcome::Failed,
            "twilio:20003",
        );
        assert_eq!(key.to_field(), "sms|server|1|failed|twilio:20003");
        assert_eq!(LedgerKey::parse_field(&key.to_field()), Some(key));
        assert_eq!(
            LedgerKey::parse_field("microsoft_teams|project|0|not_answered|"),
            Some(LedgerKey {
                channel: DeliveryChannel::MicrosoftTeams,
                config: DeliveryConfig::Project,
                is_on_call_page: false,
                outcome: DeliveryOutcome::NotAnswered,
                reason: String::new(),
            })
        );
        for field in [
            "sms|server|1|failed",
            "fax|server|1|failed|",
            "sms|server|2|failed|",
            "sms|server|1|exploded|",
            "sms|server|1|failed|+15551234567",
            "sms|server|1|failed|Twilio:20003",
        ] {
            assert_eq!(LedgerKey::parse_field(field), None, "{field}");
        }
    }

    #[test]
    fn every_channel_and_outcome_reads_back_as_written() {
        for (channel, text, display_name) in CHANNELS {
            assert_eq!(DeliveryChannel::parse(text), Some(channel));
            assert_eq!(channel.as_str(), text);
            assert_eq!(channel.name(), display_name);
        }
        assert_eq!(DeliveryConfig::parse("invalid"), None);
        for (outcome, text) in OUTCOMES {
            assert_eq!(DeliveryOutcome::parse(text), Some(outcome));
        }
        assert_eq!(DeliveryChannel::Email.page_order(), 0);
        assert_eq!(DeliveryChannel::CustomChannel.page_order(), 11);
        assert_eq!(DeliveryChannel::OnCallPolicy.page_order(), 12);
    }

    #[test]
    fn a_reason_is_labelled_by_its_source_and_a_network_code_by_itself() {
        assert_eq!(reason_label("twilio:20003"), "Twilio 20003");
        assert_eq!(reason_label("meta:131047"), "Meta 131047");
        assert_eq!(reason_label("telegram:403"), "Telegram 403");
        assert_eq!(
            reason_label("expo:DeviceNotRegistered"),
            "Expo DeviceNotRegistered"
        );
        assert_eq!(reason_label("smtp:535"), "SMTP 535");
        assert_eq!(reason_label("http:502"), "HTTP 502");
        assert_eq!(reason_label("slack:token_revoked"), "Slack token_revoked");
        assert_eq!(reason_label("net:ECONNREFUSED"), "ECONNREFUSED");
        assert_eq!(reason_label(""), "");
        assert_eq!(reason_label("not a reason"), "");
    }

    #[test]
    fn the_hours_read_are_this_one_the_one_before_and_the_day_s_first() {
        // 2026-12-17T12:30:20Z.
        let now = 1_797_510_620_000_i64;
        let this_hour = hour_start_ms(now);
        assert_eq!(
            minute_hours(now),
            vec![this_hour, this_hour - HOUR_MS, this_hour - 24 * HOUR_MS]
        );
        let day = day_hours(now);
        assert_eq!(day.len(), 24);
        assert_eq!(day.first(), Some(&(this_hour - 23 * HOUR_MS)));
        assert_eq!(day.last(), Some(&this_hour));
        // On the hour, the day starts in the hour before the one 24 hours back.
        let on_the_hour = this_hour;
        assert_eq!(minute_hours(on_the_hour).len(), 3);
        assert_eq!(window_start_ms(now, HOUR_MS), this_hour - 30 * MINUTE_MS);
    }
}
