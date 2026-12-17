//! The on-call pages, counted in Valkey, as OneUptime Health reads them
//! (#14998, the Node release's `NotificationDeliveryLedger`, #12948): the
//! check `notification-delivery`.
//!
//! The Node release counted every message in one Valkey hash an hour, its
//! fields `"<minute>|<count's key>"` ([`LedgerKey::to_field`]), and in one
//! hash an hour by the hour. This release keeps the same keys and fields,
//! so what a Node release counted is read too, and counts each on-call
//! page's notification as its send result is written
//! (`ou_workers::user_notifications`): sent, failed, or deliberately not sent
//! (its project blocked, the channel turned off, too little balance), which
//! is no failure of the server's. A count never fails or slows a send:
//! nothing waits for it, and one that cannot be written is dropped and said
//! at debug only.
//!
//! OneUptime Health reads the last hour by the minute and says when on-call
//! pages fail: at least [`ON_CALL_PAGES_FAILING_MIN_COUNT`] failed in the
//! last hour, at least [`ON_CALL_PAGES_FAILING_MIN_SHARE`] of those sent - a
//! few pages to numbers that do not exist on a busy server are not the
//! server failing - with their reasons.
//!
//! Not counted yet, so not looked for: why a page failed, as a provider's
//! code (each is counted with none, "no error code"); whose account sent it
//! (each is counted as the server's); what the providers say later
//! (delivered, undelivered, answered); the messages that are no on-call
//! page; on-call policy runs that never started; the projects a failure
//! affects; and the mail service's bounces and complaints.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::ValkeyCacheBackend;
use ou_config::setup::InstallKind;

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.NotificationDelivery`).
pub const NOTIFICATION_DELIVERY_CHECK: &str = "notification-delivery";
/// The finding of on-call pages that fail (`OnCallPagesFailing`).
pub const ON_CALL_PAGES_FAILING: &str = "on-call-pages-failing";
/// At least this many failed in the last hour (`ON_CALL_PAGES_FAILING_MIN_COUNT`).
pub const ON_CALL_PAGES_FAILING_MIN_COUNT: u64 = 5;
/// And at least this share of those handed to a provider
/// (`ON_CALL_PAGES_FAILING_MIN_SHARE`).
pub const ON_CALL_PAGES_FAILING_MIN_SHARE: f64 = 0.2;
/// The most reasons the finding names (`ON_CALL_PAGES_FAILING_MAX_REASONS`).
pub const ON_CALL_PAGES_FAILING_MAX_REASONS: usize = 3;

const MINUTES_KEY_PREFIX: &str = "notification-delivery-minutes:";
const HOURS_KEY_PREFIX: &str = "notification-delivery-hours:";
/// Two days: the last 24 hours are read, and their first hour's minutes.
const TTL: Duration = Duration::from_secs(48 * 60 * 60);
const MINUTE_MS: i64 = 60 * 1000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
/// No Valkey command here may take longer than this.
const COMMAND_TIMEOUT: Duration = Duration::from_millis(1500);
const FIELD_SEPARATOR: char = '|';

/// The way a message went (`NotificationDeliveryLedgerChannel`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    /// No channel: an on-call policy's run that never started.
    OnCallPolicy,
}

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

impl DeliveryChannel {
    /// As a count's field writes it.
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

    fn parse(text: &str) -> Option<Self> {
        CHANNELS
            .iter()
            .find(|(_, known, _)| *known == text)
            .map(|(channel, _, _)| *channel)
    }
}

/// Whose settings sent it (`NotificationDeliveryLedgerConfig`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeliveryConfig {
    /// The server's own.
    Server,
    /// A project's own account.
    Project,
}

impl DeliveryConfig {
    fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Project => "project",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "server" => Some(Self::Server),
            "project" => Some(Self::Project),
            _ => None,
        }
    }
}

/// How it went (`NotificationDeliveryLedgerOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeliveryOutcome {
    Sent,
    Failed,
    NotSent,
    Delivered,
    Undelivered,
    Answered,
    NotAnswered,
    NotStarted,
    Complained,
}

const OUTCOMES: [(DeliveryOutcome, &str); 9] = [
    (DeliveryOutcome::Sent, "sent"),
    (DeliveryOutcome::Failed, "failed"),
    (DeliveryOutcome::NotSent, "not_sent"),
    (DeliveryOutcome::Delivered, "delivered"),
    (DeliveryOutcome::Undelivered, "undelivered"),
    (DeliveryOutcome::Answered, "answered"),
    (DeliveryOutcome::NotAnswered, "not_answered"),
    (DeliveryOutcome::NotStarted, "not_started"),
    (DeliveryOutcome::Complained, "complained"),
];

impl DeliveryOutcome {
    fn as_str(self) -> &'static str {
        OUTCOMES
            .iter()
            .find(|(outcome, _)| *outcome == self)
            .map_or("", |(_, text)| *text)
    }

    fn parse(text: &str) -> Option<Self> {
        OUTCOMES
            .iter()
            .find(|(_, known)| *known == text)
            .map(|(outcome, _)| *outcome)
    }

    /// Failed, or never arrived: what a success rate takes off.
    fn is_failure(self) -> bool {
        matches!(self, Self::Failed | Self::Undelivered)
    }
}

/// What one count is of (`NotificationDeliveryLedgerKey`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LedgerKey {
    pub channel: DeliveryChannel,
    pub config: DeliveryConfig,
    pub is_on_call_page: bool,
    pub outcome: DeliveryOutcome,
    /// Why it failed, as `"<source>:<code>"`, or "" when nothing said.
    pub reason: String,
}

/// Whether a reason is "" or shaped as one: `"<source>:<code>"`.
fn is_reason_shaped(reason: &str) -> bool {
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

/// A reason as a finding names it: "Twilio 20003", "ECONNREFUSED" (`getReasonLabel`).
fn reason_label(reason: &str) -> String {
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

/// A count of one minute (`NotificationDeliveryLedgerMinuteCount`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinuteCount {
    pub key: LedgerKey,
    pub minute_ms: i64,
    pub count: u64,
}

fn hour_start_ms(ms: i64) -> i64 {
    ms.div_euclid(HOUR_MS) * HOUR_MS
}

/// Where a window of `length_ms` ending now starts: its minute, read whole.
fn window_start_ms(now_ms: i64, length_ms: i64) -> i64 {
    (now_ms - length_ms).div_euclid(MINUTE_MS) * MINUTE_MS
}

/// The counts in Valkey, under the Node release's keys or a test's own.
#[derive(Debug, Clone)]
pub struct DeliveryLedger {
    valkey: Arc<ValkeyCacheBackend>,
    prefix: String,
}

/// The ledger this process counts its on-call pages in, once the server
/// installed it ([`install`]): none in a test's composition, which leaves
/// no count in the Valkey the tests share.
static INSTALLED: OnceLock<DeliveryLedger> = OnceLock::new();

/// Installs the ledger this process counts its on-call pages in: once.
pub fn install(ledger: DeliveryLedger) {
    let _ = INSTALLED.set(ledger);
}

/// Counts one on-call page's notification, `outcome` on `channel`, without
/// waiting (`NotificationDeliveryLedger.record`): a send is never failed or
/// slowed by its count. Nothing where no ledger is installed.
pub fn record_on_call_page(channel: DeliveryChannel, outcome: DeliveryOutcome) {
    let Some(ledger) = INSTALLED.get() else {
        return;
    };
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let ledger = ledger.clone();
    let key = LedgerKey {
        channel,
        // Whose account sent it is not known where the result is written.
        config: DeliveryConfig::Server,
        is_on_call_page: true,
        outcome,
        reason: String::new(),
    };
    runtime.spawn(async move {
        if let Err(err) = ledger.write(&key, Utc::now()).await {
            tracing::debug!("Could not count an on-call page for OneUptime Health: {err}");
        }
    });
}

async fn bounded<T>(
    command: impl std::future::Future<Output = Result<T, ou_cache::CacheError>>,
) -> Result<T, String> {
    match tokio::time::timeout(COMMAND_TIMEOUT, command).await {
        Ok(Ok(answer)) => Ok(answer),
        Ok(Err(err)) => Err(err.to_string()),
        Err(_) => Err(format!(
            "Valkey did not answer within {} ms",
            COMMAND_TIMEOUT.as_millis()
        )),
    }
}

impl DeliveryLedger {
    /// The counts in `valkey`, under the Node release's keys.
    pub fn new(valkey: Arc<ValkeyCacheBackend>) -> Self {
        Self {
            valkey,
            prefix: String::new(),
        }
    }

    /// The counts under keys that start with `prefix`: a test's own.
    pub fn with_prefix(mut self, prefix: &str) -> Self {
        self.prefix = prefix.to_string();
        self
    }

    fn minutes_key(&self, hour_ms: i64) -> String {
        format!("{}{MINUTES_KEY_PREFIX}{hour_ms}", self.prefix)
    }

    fn hours_key(&self, hour_ms: i64) -> String {
        format!("{}{HOURS_KEY_PREFIX}{hour_ms}", self.prefix)
    }

    /// Counts one message at `at` (`write`): by its minute and by its hour.
    /// A reason is kept for a failure alone.
    pub async fn write(&self, key: &LedgerKey, at: DateTime<Utc>) -> Result<(), String> {
        let mut key = key.clone();
        if !key.outcome.is_failure() || !is_reason_shaped(&key.reason) {
            key.reason = String::new();
        }
        let field = key.to_field();
        let at_ms = at.timestamp_millis();
        let hour_ms = hour_start_ms(at_ms);
        let minute_ms = at_ms.div_euclid(MINUTE_MS) * MINUTE_MS;
        bounded(self.valkey.hash_increment_with_expiry(
            &self.minutes_key(hour_ms),
            &format!("{minute_ms}|{field}"),
            1,
            TTL,
        ))
        .await?;
        bounded(
            self.valkey
                .hash_increment_with_expiry(&self.hours_key(hour_ms), &field, 1, TTL),
        )
        .await?;
        Ok(())
    }

    /// The counts by the minute of the hour `now` is in and of the hour
    /// before it, which hold the last hour.
    pub async fn read_last_hour(&self, now: DateTime<Utc>) -> Result<Vec<MinuteCount>, String> {
        let this_hour = hour_start_ms(now.timestamp_millis());
        let mut minutes = Vec::new();
        for hour_ms in [this_hour - HOUR_MS, this_hour] {
            let entries = bounded(self.valkey.hash_entries(&self.minutes_key(hour_ms))).await?;
            for (field, value) in entries {
                let Some((minute, rest)) = field.split_once(FIELD_SEPARATOR) else {
                    continue;
                };
                let (Ok(minute_ms), Some(key), Ok(count)) = (
                    minute.parse::<i64>(),
                    LedgerKey::parse_field(rest),
                    value.parse::<u64>(),
                ) else {
                    continue;
                };
                if count > 0 {
                    minutes.push(MinuteCount {
                        key,
                        minute_ms,
                        count,
                    });
                }
            }
        }
        Ok(minutes)
    }
}

/// The counts of one channel, or of every on-call page, over one window
/// (`NotificationDeliveryCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeliveryCounts {
    pub sent: u64,
    pub failed: u64,
    pub not_sent: u64,
    pub delivered: u64,
    pub undelivered: u64,
    pub answered: u64,
    pub not_answered: u64,
}

impl DeliveryCounts {
    fn add(&mut self, outcome: DeliveryOutcome, count: u64) {
        match outcome {
            DeliveryOutcome::Sent => self.sent += count,
            DeliveryOutcome::Failed => self.failed += count,
            DeliveryOutcome::NotSent => self.not_sent += count,
            DeliveryOutcome::Delivered => self.delivered += count,
            DeliveryOutcome::Undelivered => self.undelivered += count,
            DeliveryOutcome::Answered => self.answered += count,
            DeliveryOutcome::NotAnswered => self.not_answered += count,
            DeliveryOutcome::NotStarted | DeliveryOutcome::Complained => {}
        }
    }

    /// Failed, or never arrived (`getFailures`).
    pub fn failures(&self) -> u64 {
        self.failed + self.undelivered
    }
}

/// The on-call pages that failed of one channel and reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFailures {
    pub channel: DeliveryChannel,
    pub reason: String,
    pub count: u64,
}

/// What OneUptime Health reads of the last hour (`NotificationDeliveryFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryFacts {
    pub on_call_pages_last_hour: DeliveryCounts,
    /// By channel and reason, the most first.
    pub on_call_failures_last_hour: Vec<PageFailures>,
}

/// The facts of the minutes counted, at `now` (`getFacts`): the last hour's.
pub fn facts(minutes: &[MinuteCount], now: DateTime<Utc>) -> DeliveryFacts {
    let now_ms = now.timestamp_millis();
    let from_ms = window_start_ms(now_ms, HOUR_MS);
    let mut pages = DeliveryCounts::default();
    let mut failures: Vec<PageFailures> = Vec::new();
    let mut index: HashMap<(DeliveryChannel, String), usize> = HashMap::new();
    for entry in minutes.iter().filter(|entry| {
        // A server whose clock is ahead may have counted the next minute already.
        entry.minute_ms >= from_ms && entry.minute_ms <= now_ms + MINUTE_MS
    }) {
        let key = &entry.key;
        if !key.is_on_call_page || key.channel == DeliveryChannel::OnCallPolicy {
            continue;
        }
        pages.add(key.outcome, entry.count);
        if !key.outcome.is_failure() {
            continue;
        }
        let at = *index
            .entry((key.channel, key.reason.clone()))
            .or_insert_with(|| {
                failures.push(PageFailures {
                    channel: key.channel,
                    reason: key.reason.clone(),
                    count: 0,
                });
                failures.len() - 1
            });
        if let Some(kept) = failures.get_mut(at) {
            kept.count += entry.count;
        }
    }
    failures.sort_by(|a, b| {
        b.count
            .cmp(&a.count)
            .then_with(|| a.channel.as_str().cmp(b.channel.as_str()))
    });
    DeliveryFacts {
        on_call_pages_last_hour: pages,
        on_call_failures_last_hour: failures,
    }
}

/// Whether on-call pages fail (`isOnCallPagesFailing`): at least
/// [`ON_CALL_PAGES_FAILING_MIN_COUNT`] failed in the last hour, and at least
/// [`ON_CALL_PAGES_FAILING_MIN_SHARE`] of those handed to a provider.
pub fn is_on_call_pages_failing(facts: &DeliveryFacts) -> bool {
    let pages = &facts.on_call_pages_last_hour;
    let failures = pages.failures();
    let handed_over = (pages.sent + pages.failed).max(failures);
    failures >= ON_CALL_PAGES_FAILING_MIN_COUNT
        && handed_over > 0
        && failures as f64 / handed_over as f64 >= ON_CALL_PAGES_FAILING_MIN_SHARE
}

/// The reasons the finding names, the most first: "SMS: Twilio 20003 (9);
/// Email: SMTP 535 (3)" (`describeFailures`). Never a number or an address:
/// a reason is a code.
pub fn describe_failures(facts: &DeliveryFacts) -> String {
    let failures = &facts.on_call_failures_last_hour;
    let mut parts: Vec<String> = failures
        .iter()
        .take(ON_CALL_PAGES_FAILING_MAX_REASONS)
        .map(|entry| {
            let label = reason_label(&entry.reason);
            let label = if label.is_empty() {
                "no error code".to_string()
            } else {
                label
            };
            format!("{}: {label} ({})", entry.channel.name(), entry.count)
        })
        .collect();
    let others: u64 = failures
        .iter()
        .skip(ON_CALL_PAGES_FAILING_MAX_REASONS)
        .map(|entry| entry.count)
        .sum();
    if others > 0 {
        parts.push(format!("other reasons ({others})"));
    }
    if parts.is_empty() {
        "no error code".to_string()
    } else {
        parts.join("; ")
    }
}

/// What the last hour's on-call pages say is wrong (`notificationDeliveryFindings`).
pub fn notification_delivery_findings(
    facts: &DeliveryFacts,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    if !is_on_call_pages_failing(facts) {
        return Vec::new();
    }
    let catalogue = catalogue();
    vec![finding(
        ON_CALL_PAGES_FAILING,
        InstallationHealthLevel::Fix,
        install_kind,
    )
    .value("reasons", describe_failures(facts))
    .plural(
        "pages",
        catalogue.plural("onCallPages", facts.on_call_pages_last_hour.failures()),
    )
    .admin_path(catalogue.admin_path("delivery"))
    .build()]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-12-17T12:30:20Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn page(channel: DeliveryChannel, outcome: DeliveryOutcome, reason: &str) -> LedgerKey {
        LedgerKey {
            channel,
            config: DeliveryConfig::Server,
            is_on_call_page: true,
            outcome,
            reason: reason.to_string(),
        }
    }

    fn minute(key: LedgerKey, minutes_ago: i64, count: u64) -> MinuteCount {
        let ms = (now() - chrono::Duration::minutes(minutes_ago)).timestamp_millis();
        MinuteCount {
            key,
            minute_ms: ms.div_euclid(MINUTE_MS) * MINUTE_MS,
            count,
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
    fn the_last_hour_s_pages_are_counted_by_outcome_and_failures_by_channel_and_reason() {
        let minutes = vec![
            minute(
                page(
                    DeliveryChannel::Sms,
                    DeliveryOutcome::Failed,
                    "twilio:20003",
                ),
                5,
                6,
            ),
            minute(
                page(
                    DeliveryChannel::Sms,
                    DeliveryOutcome::Failed,
                    "twilio:20003",
                ),
                30,
                3,
            ),
            minute(
                page(DeliveryChannel::Email, DeliveryOutcome::Failed, "smtp:535"),
                10,
                3,
            ),
            minute(
                page(DeliveryChannel::Email, DeliveryOutcome::Sent, ""),
                10,
                20,
            ),
            minute(
                page(DeliveryChannel::Call, DeliveryOutcome::Undelivered, ""),
                2,
                1,
            ),
            // More than an hour ago, a message that is no page, and a policy run.
            minute(
                page(
                    DeliveryChannel::Sms,
                    DeliveryOutcome::Failed,
                    "twilio:20003",
                ),
                70,
                50,
            ),
            minute(
                LedgerKey {
                    is_on_call_page: false,
                    ..page(DeliveryChannel::Email, DeliveryOutcome::Failed, "")
                },
                5,
                40,
            ),
            minute(
                page(
                    DeliveryChannel::OnCallPolicy,
                    DeliveryOutcome::NotStarted,
                    "",
                ),
                5,
                2,
            ),
        ];
        let read = facts(&minutes, now());
        assert_eq!(
            read.on_call_pages_last_hour,
            DeliveryCounts {
                sent: 20,
                failed: 12,
                undelivered: 1,
                ..DeliveryCounts::default()
            }
        );
        assert_eq!(
            read.on_call_failures_last_hour,
            vec![
                PageFailures {
                    channel: DeliveryChannel::Sms,
                    reason: "twilio:20003".to_string(),
                    count: 9
                },
                PageFailures {
                    channel: DeliveryChannel::Email,
                    reason: "smtp:535".to_string(),
                    count: 3
                },
                PageFailures {
                    channel: DeliveryChannel::Call,
                    reason: String::new(),
                    count: 1
                },
            ]
        );
        assert!(is_on_call_pages_failing(&read));
        assert_eq!(
            describe_failures(&read),
            "SMS: Twilio 20003 (9); Email: SMTP 535 (3); Phone call: no error code (1)"
        );
        let found = notification_delivery_findings(&read, InstallKind::DockerCompose);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].id, "on-call-pages-failing");
        assert_eq!(found[0].level, InstallationHealthLevel::Fix);
        assert_eq!(
            found[0].sentence,
            "13 on-call pages failed to deliver in the last hour: SMS: Twilio 20003 (9); Email: SMTP 535 (3); Phone call: no error code (1)."
        );
        assert_eq!(
            found[0].admin_path.as_deref(),
            Some("/admin/health/delivery")
        );
    }

    #[test]
    fn a_few_failures_on_a_busy_server_are_not_the_server_failing() {
        // Four failures: fewer than five.
        let few = facts(
            &[minute(
                page(DeliveryChannel::Sms, DeliveryOutcome::Failed, ""),
                5,
                4,
            )],
            now(),
        );
        assert!(!is_on_call_pages_failing(&few));
        // Six of 100 handed over: under a fifth.
        let busy = facts(
            &[
                minute(
                    page(DeliveryChannel::Sms, DeliveryOutcome::Failed, ""),
                    5,
                    6,
                ),
                minute(page(DeliveryChannel::Sms, DeliveryOutcome::Sent, ""), 5, 94),
            ],
            now(),
        );
        assert!(!is_on_call_pages_failing(&busy));
        assert!(notification_delivery_findings(&busy, InstallKind::Kubernetes).is_empty());
        // Nothing counted: nothing said.
        assert!(!is_on_call_pages_failing(&facts(&[], now())));
    }

    #[test]
    fn more_than_three_reasons_are_said_as_other_reasons() {
        let minutes: Vec<MinuteCount> = [
            (DeliveryChannel::Sms, 5),
            (DeliveryChannel::Email, 4),
            (DeliveryChannel::Call, 3),
            (DeliveryChannel::Push, 2),
            (DeliveryChannel::Telegram, 1),
        ]
        .into_iter()
        .map(|(channel, count)| minute(page(channel, DeliveryOutcome::Failed, ""), 5, count))
        .collect();
        assert_eq!(
            describe_failures(&facts(&minutes, now())),
            "SMS: no error code (5); Email: no error code (4); Phone call: no error code (3); other reasons (3)"
        );
    }

    #[test]
    fn a_reason_is_labelled_by_its_source_and_a_network_code_by_itself() {
        assert_eq!(reason_label("twilio:20003"), "Twilio 20003");
        assert_eq!(reason_label("net:ECONNREFUSED"), "ECONNREFUSED");
        assert_eq!(reason_label(""), "");
        assert_eq!(reason_label("not a reason"), "");
    }
}
