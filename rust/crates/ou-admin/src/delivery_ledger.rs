//! How every project's notifications went, as OneUptime Health reads the
//! counts (#12948, #14868, the Node release's `NotificationDeliveryLedgerUtil`
//! and `AdminHealthDelivery`): the Delivery page's answer
//! (`GET /api/admin/health/delivery`, [`summarize`]), the support bundle's
//! hours ([`hour_buckets`]), and the check `notification-delivery`
//! ([`facts`], [`notification_delivery_findings`]).
//!
//! Every sender counts what it sends in the server's cache through `ou-delivery-ledger`,
//! which sits below them all (the email, SMS, call, push, WhatsApp, Telegram,
//! webhook, custom channel and workspace senders, and the paging engine's
//! policy runs that never started): by channel, whose settings sent it,
//! whether it was an on-call page, how it went and why it failed, as a code.
//! The keys and fields are the Node release's, so what a Node release counted
//! is read too. This module reads them.
//!
//! OneUptime Health says when on-call pages fail: at least
//! [`ON_CALL_PAGES_FAILING_MIN_COUNT`] failed in the last hour, at least
//! [`ON_CALL_PAGES_FAILING_MIN_SHARE`] of those sent - a few pages to numbers
//! that do not exist on a busy server are not the server failing - with their
//! reasons.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_config::setup::InstallKind;
use serde::Serialize;

pub use ou_delivery_ledger::{
    hour_start_ms, install, reason, reason_label, window_start_ms, DeliveryChannel, DeliveryConfig,
    DeliveryLedger, DeliveryOutcome, HourCount, LedgerKey, LedgerRead, LedgerRecord, MinuteCount,
    ProjectsRead, DAY_MS, HOUR_MS, LEDGER_KEYS_START, MINUTE_MS, NOTIFICATION_DELIVERY_CHANNELS,
};

use crate::health_catalogue::{catalogue, finding, HealthFinding};
use crate::health_history::iso;
use crate::status_health::InstallationHealthLevel;

/// The check (`InstallationHealthCheck.NotificationDelivery`).
pub const NOTIFICATION_DELIVERY_CHECK: &str = "notification-delivery";
/// The finding of on-call pages that fail (`OnCallPagesFailing`).
pub const ON_CALL_PAGES_FAILING: &str = "on-call-pages-failing";
/// The finding of policy runs that did not start (`OnCallPolicyRunsNotStarted`).
pub const ON_CALL_POLICY_RUNS_NOT_STARTED: &str = "on-call-policy-runs-not-started";
/// The finding of too many emails marked as spam (`EmailComplaintRateHigh`).
pub const EMAIL_COMPLAINT_RATE_HIGH: &str = "email-complaint-rate-high";
/// The finding of too many emails that bounce (`EmailBounceRateHigh`).
pub const EMAIL_BOUNCE_RATE_HIGH: &str = "email-bounce-rate-high";
/// At least this many failed in the last hour (`ON_CALL_PAGES_FAILING_MIN_COUNT`).
pub const ON_CALL_PAGES_FAILING_MIN_COUNT: u64 = 5;
/// And at least this share of those handed to a provider
/// (`ON_CALL_PAGES_FAILING_MIN_SHARE`).
pub const ON_CALL_PAGES_FAILING_MIN_SHARE: f64 = 0.2;
/// The most reasons the finding names (`ON_CALL_PAGES_FAILING_MAX_REASONS`).
pub const ON_CALL_PAGES_FAILING_MAX_REASONS: usize = 3;

/// One window's counts and success (`NotificationDeliveryWindow`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryWindow {
    pub counts: DeliveryCounts,
    /// Of the messages handed to a provider, the share it took and did not
    /// report undelivered later, from 0 to 100: `None` when none was handed to
    /// one. Those deliberately not sent are left out.
    pub success_percent: Option<f64>,
}

impl DeliveryWindow {
    /// A window of `counts` (`toWindow`).
    pub fn of(counts: DeliveryCounts) -> Self {
        Self {
            counts,
            success_percent: success_percent(&counts),
        }
    }
}

/// Projects with a failed message, by whose settings sent it
/// (`NotificationDeliveryProjectsAffected`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct ProjectsAffected {
    pub server: u64,
    pub project: u64,
}

/// Projects affected in the last hour and the last 24 hours.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectsAffectedWindows {
    pub last_hour: ProjectsAffected,
    pub last_day: ProjectsAffected,
}

/// One channel's messages (`NotificationDeliveryChannelSummary`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChannelSummary {
    #[serde(serialize_with = "serialize_channel")]
    pub channel: DeliveryChannel,
    pub last_hour: DeliveryWindow,
    pub last_day: DeliveryWindow,
    pub projects_affected: ProjectsAffectedWindows,
}

/// Why messages of a channel failed, sent by whose settings
/// (`NotificationDeliveryReasonSummary`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReasonSummary {
    #[serde(serialize_with = "serialize_channel")]
    pub channel: DeliveryChannel,
    #[serde(serialize_with = "serialize_config")]
    pub config: DeliveryConfig,
    /// The kept code, or "" when nothing said why.
    pub reason: String,
    /// The code as the page names it, in every language: "Twilio 20003"; "" with none.
    pub label: String,
    /// What it means, a key of the Admin Dashboard's locales; `None` for a
    /// code the server has no words for.
    pub meaning: Option<String>,
    /// Its provider's page.
    pub url: Option<String>,
    pub last_hour: u64,
    pub last_day: u64,
}

/// Every on-call page, on every channel, over both windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OnCallPagesSummary {
    pub last_hour: DeliveryWindow,
    pub last_day: DeliveryWindow,
}

/// On-call policy runs that never started, over both windows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PolicyRunsNotStarted {
    pub last_hour: u64,
    pub last_day: u64,
}

/// The server's own emails of the last 24 hours, and those its mail service
/// said bounced for good or were marked as spam (#12950, `EmailReputationCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct EmailReputation {
    pub sent: u64,
    pub bounced: u64,
    pub complained: u64,
}

/// The body of `GET /api/admin/health/delivery` (`NotificationDeliveryAnswer`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeliveryAnswer {
    /// `false` when Valkey could not be read: nothing is then said of delivery.
    pub is_checked: bool,
    pub checked_at: String,
    /// Every channel, in [`NOTIFICATION_DELIVERY_CHANNELS`]' order.
    pub channels: Vec<ChannelSummary>,
    /// Why messages failed, the most in the last hour first.
    pub reasons: Vec<ReasonSummary>,
    pub on_call_pages: OnCallPagesSummary,
    pub policy_runs_not_started: PolicyRunsNotStarted,
    pub email_reputation: EmailReputation,
}

/// One count of an hour, as the support bundle keeps it (`NotificationDeliveryLedgerCount`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleCount {
    #[serde(serialize_with = "serialize_channel")]
    pub channel: DeliveryChannel,
    #[serde(serialize_with = "serialize_config")]
    pub config: DeliveryConfig,
    pub is_on_call_page: bool,
    #[serde(serialize_with = "serialize_outcome")]
    pub outcome: DeliveryOutcome,
    pub reason: String,
    pub count: u64,
}

/// One hour of counts, as the support bundle keeps them (`NotificationDeliveryHourBucket`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HourBucket {
    /// When the hour starts, ISO.
    pub hour_start: String,
    pub counts: Vec<BundleCount>,
}

fn serialize_channel<S: serde::Serializer>(
    channel: &DeliveryChannel,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(channel.as_str())
}

fn serialize_config<S: serde::Serializer>(
    config: &DeliveryConfig,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(config.as_str())
}

fn serialize_outcome<S: serde::Serializer>(
    outcome: &DeliveryOutcome,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(outcome.as_str())
}

/// One count of either window: its key and how many.
struct Counted<'a> {
    key: &'a LedgerKey,
    count: u64,
}

/// The counts of the last hour, read by the minute (`getLastHour`).
fn last_hour<'a>(minutes: &'a [MinuteCount], now_ms: i64) -> Vec<Counted<'a>> {
    let from_ms = window_start_ms(now_ms, HOUR_MS);
    minutes
        .iter()
        // A server whose clock is ahead may have counted the next minute already.
        .filter(|entry| entry.minute_ms >= from_ms && entry.minute_ms <= now_ms + MINUTE_MS)
        .map(|entry| Counted {
            key: &entry.key,
            count: entry.count,
        })
        .collect()
}

/// The counts of the last 24 hours (`getLastDay`): each whole hour's by the
/// hour, and the minutes of the hour they start in that are in them.
fn last_day<'a>(read: &'a LedgerRead, now_ms: i64) -> Vec<Counted<'a>> {
    let from_ms = window_start_ms(now_ms, DAY_MS);
    let first_hour = hour_start_ms(from_ms);
    let this_hour = hour_start_ms(now_ms);
    read.minutes
        .iter()
        .filter(|entry| hour_start_ms(entry.minute_ms) == first_hour && entry.minute_ms >= from_ms)
        .map(|entry| Counted {
            key: &entry.key,
            count: entry.count,
        })
        .chain(
            read.hours
                .iter()
                .filter(|entry| entry.hour_ms > first_hour && entry.hour_ms <= this_hour)
                .map(|entry| Counted {
                    key: &entry.key,
                    count: entry.count,
                }),
        )
        .collect()
}

/// The counts of `entries` that `matches`, by outcome (`countOutcomes`).
fn count_outcomes(entries: &[Counted<'_>], matches: impl Fn(&LedgerKey) -> bool) -> DeliveryCounts {
    let mut counts = DeliveryCounts::default();
    for entry in entries.iter().filter(|entry| matches(entry.key)) {
        counts.add(entry.key.outcome, entry.count);
    }
    counts
}

/// The window's success (`getSuccessPercent`): of those handed to a provider,
/// the share it took and did not report undelivered later.
fn success_percent(counts: &DeliveryCounts) -> Option<f64> {
    let handed_over = counts.sent + counts.failed;
    if handed_over == 0 {
        return None;
    }
    let succeeded = handed_over.saturating_sub(counts.failures());
    Some((succeeded as f64 / handed_over as f64 * 100.0).min(100.0))
}

/// An on-call page's notification: every channel's, a policy's run apart.
fn is_on_call_page(key: &LedgerKey) -> bool {
    key.is_on_call_page && key.channel != DeliveryChannel::OnCallPolicy
}

/// Policy runs that never started (`countPolicyRunsNotStarted`).
fn policy_runs_not_started(entries: &[Counted<'_>]) -> u64 {
    entries
        .iter()
        .filter(|entry| {
            entry.key.channel == DeliveryChannel::OnCallPolicy
                && entry.key.outcome == DeliveryOutcome::NotStarted
        })
        .map(|entry| entry.count)
        .sum()
}

/// How many projects a channel's failures reached (`getProjectsAffected`).
fn projects_affected(
    projects: &[ProjectsRead],
    channel: DeliveryChannel,
) -> ProjectsAffectedWindows {
    let of = |config: DeliveryConfig| {
        projects
            .iter()
            .find(|entry| entry.channel == channel && entry.config == config)
    };
    let server = of(DeliveryConfig::Server);
    let project = of(DeliveryConfig::Project);
    ProjectsAffectedWindows {
        last_hour: ProjectsAffected {
            server: server.map_or(0, |entry| entry.last_hour),
            project: project.map_or(0, |entry| entry.last_hour),
        },
        last_day: ProjectsAffected {
            server: server.map_or(0, |entry| entry.last_day),
            project: project.map_or(0, |entry| entry.last_day),
        },
    }
}

/// Why messages failed, the most in the last hour first (`getReasons`), each
/// said as the server says a code (`toAnswer`, `NotificationDeliveryReason.describe`).
fn reasons(last_hour: &[Counted<'_>], last_day: &[Counted<'_>]) -> Vec<ReasonSummary> {
    let mut found: Vec<ReasonSummary> = Vec::new();
    let mut index: HashMap<(DeliveryChannel, DeliveryConfig, String), usize> = HashMap::new();
    for (entries, is_last_hour) in [(last_hour, true), (last_day, false)] {
        for entry in entries {
            let key = entry.key;
            if key.channel == DeliveryChannel::OnCallPolicy || !key.outcome.is_failure() {
                continue;
            }
            let at = *index
                .entry((key.channel, key.config, key.reason.clone()))
                .or_insert_with(|| {
                    let (label, meaning, url) = if key.reason.is_empty() {
                        (String::new(), None, None)
                    } else {
                        let info = reason::describe(&key.reason);
                        (info.label, info.meaning.map(str::to_string), info.url)
                    };
                    found.push(ReasonSummary {
                        channel: key.channel,
                        config: key.config,
                        reason: key.reason.clone(),
                        label,
                        meaning,
                        url,
                        last_hour: 0,
                        last_day: 0,
                    });
                    found.len() - 1
                });
            if let Some(kept) = found.get_mut(at) {
                if is_last_hour {
                    kept.last_hour += entry.count;
                } else {
                    kept.last_day += entry.count;
                }
            }
        }
    }
    found.sort_by(|a, b| {
        b.last_hour
            .cmp(&a.last_hour)
            .then_with(|| b.last_day.cmp(&a.last_day))
            .then_with(|| a.channel.page_order().cmp(&b.channel.page_order()))
            .then_with(|| a.reason.cmp(&b.reason))
    });
    found
}

/// The server's own emails of the last 24 hours, bounced and marked as spam
/// (`getEmailReputation`): a project's own mail server is its own account,
/// judged by its own provider, and left out.
fn email_reputation(last_day: &[Counted<'_>]) -> EmailReputation {
    let mut counts = EmailReputation::default();
    for entry in last_day.iter().filter(|entry| {
        entry.key.channel == DeliveryChannel::Email && entry.key.config == DeliveryConfig::Server
    }) {
        match entry.key.outcome {
            DeliveryOutcome::Sent => counts.sent += entry.count,
            DeliveryOutcome::Undelivered => counts.bounced += entry.count,
            DeliveryOutcome::Complained => counts.complained += entry.count,
            _ => {}
        }
    }
    counts
}

/// What `GET /api/admin/health/delivery` answers from one read (`summarize`,
/// with each reason said as `toAnswer` says it).
pub fn summarize(read: &LedgerRead, now: DateTime<Utc>) -> DeliveryAnswer {
    let now_ms = now.timestamp_millis();
    let hour = last_hour(&read.minutes, now_ms);
    let day = last_day(read, now_ms);
    let channels = NOTIFICATION_DELIVERY_CHANNELS
        .iter()
        .map(|channel| {
            let is_channel = |key: &LedgerKey| key.channel == *channel;
            ChannelSummary {
                channel: *channel,
                last_hour: DeliveryWindow::of(count_outcomes(&hour, is_channel)),
                last_day: DeliveryWindow::of(count_outcomes(&day, is_channel)),
                projects_affected: projects_affected(&read.projects, *channel),
            }
        })
        .collect();
    DeliveryAnswer {
        is_checked: true,
        checked_at: iso(now),
        channels,
        reasons: reasons(&hour, &day),
        on_call_pages: OnCallPagesSummary {
            last_hour: DeliveryWindow::of(count_outcomes(&hour, is_on_call_page)),
            last_day: DeliveryWindow::of(count_outcomes(&day, is_on_call_page)),
        },
        policy_runs_not_started: PolicyRunsNotStarted {
            last_hour: policy_runs_not_started(&hour),
            last_day: policy_runs_not_started(&day),
        },
        email_reputation: email_reputation(&day),
    }
}

/// What is answered when Valkey could not be read: nothing said of delivery
/// (`getUncheckedAnswer`).
pub fn unchecked_answer(now: DateTime<Utc>) -> DeliveryAnswer {
    DeliveryAnswer {
        is_checked: false,
        checked_at: iso(now),
        channels: Vec::new(),
        reasons: Vec::new(),
        on_call_pages: OnCallPagesSummary {
            last_hour: DeliveryWindow::of(DeliveryCounts::default()),
            last_day: DeliveryWindow::of(DeliveryCounts::default()),
        },
        policy_runs_not_started: PolicyRunsNotStarted::default(),
        email_reputation: EmailReputation::default(),
    }
}

/// The last 24 hours, by the hour, as the support bundle keeps them: the
/// oldest first (`getHourBuckets`).
pub fn hour_buckets(read: &LedgerRead, now: DateTime<Utc>) -> Vec<HourBucket> {
    ou_delivery_ledger::day_hours(now.timestamp_millis())
        .into_iter()
        .map(|hour_ms| HourBucket {
            hour_start: DateTime::<Utc>::from_timestamp_millis(hour_ms)
                .map(iso)
                .unwrap_or_default(),
            counts: read
                .hours
                .iter()
                .filter(|entry| entry.hour_ms == hour_ms)
                .map(|entry| BundleCount {
                    channel: entry.key.channel,
                    config: entry.key.config,
                    is_on_call_page: entry.key.is_on_call_page,
                    outcome: entry.key.outcome,
                    reason: entry.key.reason.clone(),
                    count: entry.count,
                })
                .collect(),
        })
        .collect()
}

/// The counts of one channel, or of every on-call page, over one window
/// (`NotificationDeliveryCounts`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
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
            DeliveryOutcome::Undelivered | DeliveryOutcome::GivenUp => self.undelivered += count,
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

/// What OneUptime Health reads of delivery (`NotificationDeliveryFacts`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryFacts {
    pub on_call_pages_last_hour: DeliveryCounts,
    /// By channel and reason, the most first.
    pub on_call_failures_last_hour: Vec<PageFailures>,
    /// The policy runs that did not start, and paged nobody.
    pub policy_runs_not_started_last_hour: u64,
    /// The server's own emails of the last 24 hours.
    pub email_reputation: EmailReputation,
}

/// The facts of what was counted, at `now` (`getFacts`).
pub fn facts(read: &LedgerRead, now: DateTime<Utc>) -> DeliveryFacts {
    let now_ms = now.timestamp_millis();
    let hour = last_hour(&read.minutes, now_ms);
    let mut pages = DeliveryCounts::default();
    let mut failures: Vec<PageFailures> = Vec::new();
    let mut index: HashMap<(DeliveryChannel, String), usize> = HashMap::new();
    for entry in hour.iter().filter(|entry| is_on_call_page(entry.key)) {
        let key = entry.key;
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
        policy_runs_not_started_last_hour: policy_runs_not_started(&hour),
        email_reputation: email_reputation(&last_day(read, now_ms)),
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

/// What is wrong with delivery (`notificationDeliveryFindings`): on-call pages that fail, policy
/// runs that paged nobody, and the server's own emails marked as spam or bouncing too often.
pub fn notification_delivery_findings(
    facts: &DeliveryFacts,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let catalogue = catalogue();
    let mut findings = Vec::new();
    if is_on_call_pages_failing(facts) {
        let failed = facts.on_call_pages_last_hour.failures();
        findings.push(
            finding(
                ON_CALL_PAGES_FAILING,
                InstallationHealthLevel::Fix,
                install_kind,
            )
            .value("reasons", describe_failures(facts))
            .plural("pages", catalogue.plural("onCallPages", failed))
            .admin_path(catalogue.admin_path("delivery"))
            .build(),
        );
    }
    let runs = facts.policy_runs_not_started_last_hour;
    if runs > 0 {
        findings.push(
            finding(
                ON_CALL_POLICY_RUNS_NOT_STARTED,
                InstallationHealthLevel::Warn,
                install_kind,
            )
            .plural("runs", catalogue.plural("onCallPolicyRuns", runs))
            .admin_path(catalogue.admin_path("delivery"))
            .build(),
        );
    }
    findings.extend(email_reputation_findings(
        facts.email_reputation,
        install_kind,
    ));
    findings
}

/// What a mail service may review the server's account for, or stop it for (`EmailReputation`):
/// Amazon SES reviews one from 5% bounces and above 0.1% complaints, and may pause it from 10%
/// and 0.5%, and the other services hold accounts to rates like these. Fewer than five bounces
/// are no rate that one of them acts on.
fn email_reputation_findings(
    emails: EmailReputation,
    install_kind: InstallKind,
) -> Vec<HealthFinding> {
    let EmailReputation {
        sent,
        bounced,
        complained,
    } = emails;
    // An email that bounced or was marked as spam was sent, if more than a day ago.
    let sent = sent.max(bounced + complained);
    if sent == 0 {
        return Vec::new();
    }
    let percent = |count: u64| count as f64 / sent as f64 * 100.0;
    let found = |id: &str, counted: &str, count: u64, pause_from: f64| {
        let level = if percent(count) >= pause_from {
            InstallationHealthLevel::Fix
        } else {
            InstallationHealthLevel::Warn
        };
        let catalogue = catalogue();
        finding(id, level, install_kind)
            .value("rate", rate(percent(count)))
            .plural(counted, catalogue.plural("emails", count))
            .plural("sent", catalogue.plural("emails", sent))
            .admin_path(catalogue.admin_path("serverSetup.email"))
            .build()
    };
    let mut findings = Vec::new();
    if percent(complained) > 0.1 {
        findings.push(found(
            EMAIL_COMPLAINT_RATE_HIGH,
            "complaints",
            complained,
            0.5,
        ));
    }
    if bounced >= 5 && percent(bounced) >= 5.0 {
        findings.push(found(EMAIL_BOUNCE_RATE_HIGH, "bounces", bounced, 10.0));
    }
    findings
}

/// A rate as the findings say it (`formatRate`): "6.3", "10", and below one percent "0.25".
fn rate(percent: f64) -> String {
    let steps = if percent < 1.0 { 100.0 } else { 10.0 };
    ((percent * steps).round() / steps).to_string()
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

    /// The facts of the last hour alone.
    fn of_minutes(minutes: Vec<MinuteCount>) -> DeliveryFacts {
        let read = LedgerRead {
            minutes,
            ..LedgerRead::default()
        };
        facts(&read, now())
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
        let read = of_minutes(minutes);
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
        assert_eq!(found.len(), 2);
        assert_eq!(found[1].id, "on-call-policy-runs-not-started");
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
        let few = of_minutes(vec![minute(
            page(DeliveryChannel::Sms, DeliveryOutcome::Failed, ""),
            5,
            4,
        )]);
        assert!(!is_on_call_pages_failing(&few));
        // Six of 100 handed over: under a fifth.
        let busy = of_minutes(vec![
            minute(
                page(DeliveryChannel::Sms, DeliveryOutcome::Failed, ""),
                5,
                6,
            ),
            minute(page(DeliveryChannel::Sms, DeliveryOutcome::Sent, ""), 5, 94),
        ]);
        assert!(!is_on_call_pages_failing(&busy));
        assert!(notification_delivery_findings(&busy, InstallKind::Kubernetes).is_empty());
        // Nothing counted: nothing said.
        assert!(!is_on_call_pages_failing(&of_minutes(Vec::new())));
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
            describe_failures(&of_minutes(minutes)),
            "SMS: no error code (5); Email: no error code (4); Phone call: no error code (3); other reasons (3)"
        );
    }

    #[test]
    fn a_policy_run_that_did_not_start_is_a_finding_for_an_hour() {
        let run = page(
            DeliveryChannel::OnCallPolicy,
            DeliveryOutcome::NotStarted,
            "",
        );
        let found = |minutes_ago, count| {
            let read = of_minutes(vec![minute(run.clone(), minutes_ago, count)]);
            notification_delivery_findings(&read, InstallKind::Kubernetes)
        };
        for (count, sentence) in [
            (
                1,
                "1 on-call policy run did not start in the last hour, and paged nobody.",
            ),
            (
                3,
                "3 on-call policy runs did not start in the last hour, and paged nobody.",
            ),
        ] {
            let found = found(59, count);
            assert_eq!(found.len(), 1);
            assert_eq!(found[0].id, "on-call-policy-runs-not-started");
            assert_eq!(found[0].level, InstallationHealthLevel::Warn);
            assert_eq!(found[0].sentence, sentence);
            let page = found[0].admin_path.as_deref();
            assert_eq!(page, Some("/admin/health/delivery"));
        }
        assert_eq!(found(61, 3), Vec::new());
    }

    #[test]
    fn emails_are_judged_by_the_rates_that_mail_services_judge_an_account_by() {
        use InstallationHealthLevel::{Fix, Warn};
        // How many were sent, bounced and marked as spam, and what is said of it.
        for ((sent, bounced, complained), expected) in [
            ((80, 4, 0), vec![]),
            ((100, 5, 0), vec![("email-bounce-rate-high", Warn, "5")]),
            ((101, 5, 0), vec![]),
            (
                (1_000, 63, 0),
                vec![("email-bounce-rate-high", Warn, "6.3")],
            ),
            (
                (1_000, 99, 0),
                vec![("email-bounce-rate-high", Warn, "9.9")],
            ),
            ((50, 5, 0), vec![("email-bounce-rate-high", Fix, "10")]),
            (
                (500, 0, 1),
                vec![("email-complaint-rate-high", Warn, "0.2")],
            ),
            (
                (800, 0, 1),
                vec![("email-complaint-rate-high", Warn, "0.13")],
            ),
            ((1_000, 0, 1), vec![]),
            ((5_000, 0, 1), vec![]),
            ((400, 0, 2), vec![("email-complaint-rate-high", Fix, "0.5")]),
            (
                (100, 6, 1),
                vec![
                    ("email-complaint-rate-high", Fix, "1"),
                    ("email-bounce-rate-high", Warn, "6"),
                ],
            ),
            // They were sent more than a day ago.
            ((0, 0, 1), vec![("email-complaint-rate-high", Fix, "100")]),
            ((0, 0, 0), vec![]),
        ] {
            let emails = EmailReputation {
                sent,
                bounced,
                complained,
            };
            let found = email_reputation_findings(emails, InstallKind::DockerCompose);
            let said: Vec<_> = found
                .iter()
                .map(|found| {
                    (
                        found.id.as_str(),
                        found.level,
                        found.values["rate"].as_str(),
                    )
                })
                .collect();
            assert_eq!(said, expected, "{emails:?}");
        }
    }

    #[test]
    fn only_the_server_s_own_emails_of_the_last_day_are_judged() {
        let email = |outcome| LedgerKey {
            is_on_call_page: false,
            ..page(DeliveryChannel::Email, outcome, "")
        };
        let read = LedgerRead {
            hours: vec![
                hour_count(email(DeliveryOutcome::Sent), 3, 60),
                hour_count(email(DeliveryOutcome::Undelivered), 3, 6),
                hour_count(email(DeliveryOutcome::Complained), 2, 1),
                // What the mail service did not deliver itself is no bounce.
                hour_count(email(DeliveryOutcome::GivenUp), 3, 30),
                // Through a project's own mail server, and more than a day ago.
                hour_count(of_project(email(DeliveryOutcome::Sent)), 2, 900),
                hour_count(of_project(email(DeliveryOutcome::Undelivered)), 2, 90),
                hour_count(email(DeliveryOutcome::Undelivered), 30, 90),
            ],
            ..LedgerRead::default()
        };
        let found =
            notification_delivery_findings(&facts(&read, now()), InstallKind::DockerCompose);
        let said: Vec<_> = found.iter().map(|found| found.sentence.as_str()).collect();
        assert_eq!(
            said,
            [
                "Recipients marked 1 email as spam in the last 24 hours, 1.7% of the 60 emails the server sent. Mail services review an account whose complaint rate passes 0.1%.",
                "6 emails bounced for good in the last 24 hours, 10% of the 60 emails the server sent. Mail services review an account whose bounce rate reaches 5%.",
            ]
        );
        for found in &found {
            assert_eq!(found.admin_path.as_deref(), Some("/admin/settings/smtp"));
        }
    }

    fn hour_count(key: LedgerKey, hours_ago: i64, count: u64) -> HourCount {
        HourCount {
            key,
            hour_ms: hour_start_ms(now().timestamp_millis()) - hours_ago * HOUR_MS,
            count,
        }
    }

    fn of_project(key: LedgerKey) -> LedgerKey {
        LedgerKey {
            config: DeliveryConfig::Project,
            is_on_call_page: false,
            ..key
        }
    }

    /// The Delivery page's answer is Node's `summarize`: each channel's last
    /// hour by the minute and last day by the hour, the reasons the most in
    /// the last hour first with what each means, every on-call page together,
    /// the policy runs that never started, and the server's own emails.
    #[test]
    fn the_answer_counts_each_window_as_the_node_release_did() {
        let failed_sms = page(
            DeliveryChannel::Sms,
            DeliveryOutcome::Failed,
            "twilio:30003",
        );
        let read = LedgerRead {
            minutes: vec![
                minute(failed_sms.clone(), 5, 2),
                minute(page(DeliveryChannel::Sms, DeliveryOutcome::Sent, ""), 5, 6),
                // More than an hour ago: the day's alone, by the hour.
                minute(failed_sms.clone(), 90, 40),
                minute(
                    page(
                        DeliveryChannel::OnCallPolicy,
                        DeliveryOutcome::NotStarted,
                        "",
                    ),
                    3,
                    1,
                ),
            ],
            hours: vec![
                hour_count(failed_sms.clone(), 0, 2),
                hour_count(page(DeliveryChannel::Sms, DeliveryOutcome::Sent, ""), 0, 6),
                hour_count(failed_sms.clone(), 3, 4),
                hour_count(
                    of_project(page(
                        DeliveryChannel::Email,
                        DeliveryOutcome::Failed,
                        "smtp:535",
                    )),
                    2,
                    3,
                ),
                hour_count(
                    LedgerKey {
                        is_on_call_page: false,
                        ..page(DeliveryChannel::Email, DeliveryOutcome::Sent, "")
                    },
                    1,
                    50,
                ),
                hour_count(
                    LedgerKey {
                        is_on_call_page: false,
                        ..page(DeliveryChannel::Email, DeliveryOutcome::Undelivered, "")
                    },
                    1,
                    2,
                ),
                hour_count(
                    LedgerKey {
                        is_on_call_page: false,
                        ..page(DeliveryChannel::Email, DeliveryOutcome::Complained, "")
                    },
                    1,
                    1,
                ),
                hour_count(
                    page(
                        DeliveryChannel::OnCallPolicy,
                        DeliveryOutcome::NotStarted,
                        "",
                    ),
                    0,
                    1,
                ),
                hour_count(
                    page(
                        DeliveryChannel::OnCallPolicy,
                        DeliveryOutcome::NotStarted,
                        "",
                    ),
                    5,
                    2,
                ),
                // Older than the last 24 hours: not read.
                hour_count(failed_sms.clone(), 30, 99),
            ],
            projects: vec![ProjectsRead {
                channel: DeliveryChannel::Sms,
                config: DeliveryConfig::Server,
                last_hour: 1,
                last_day: 2,
            }],
        };
        let answer = summarize(&read, now());
        assert!(answer.is_checked);
        assert_eq!(answer.checked_at, "2026-12-17T12:30:20.000Z");
        assert_eq!(
            answer
                .channels
                .iter()
                .map(|channel| channel.channel.as_str())
                .collect::<Vec<_>>(),
            [
                "email",
                "sms",
                "call",
                "push",
                "whatsapp",
                "telegram",
                "slack",
                "microsoft_teams",
                "mattermost",
                "matrix",
                "webhook",
                "custom_channel"
            ]
        );
        let sms = &answer.channels[1];
        assert_eq!(sms.last_hour.counts.failed, 2);
        assert_eq!(sms.last_hour.counts.sent, 6);
        assert_eq!(sms.last_hour.success_percent, Some(75.0));
        // The day: this hour's 2 and 3 hours ago's 4, by the hour.
        assert_eq!(sms.last_day.counts.failed, 6);
        assert_eq!(
            sms.projects_affected.last_hour,
            ProjectsAffected {
                server: 1,
                project: 0
            }
        );
        assert_eq!(sms.projects_affected.last_day.server, 2);
        let email = &answer.channels[0];
        assert_eq!(email.last_hour.success_percent, None);
        assert_eq!(email.last_day.counts.sent, 50);
        assert_eq!(email.last_day.counts.failed, 3);
        assert_eq!(email.last_day.counts.undelivered, 2);
        assert_eq!(
            answer.reasons,
            vec![
                ReasonSummary {
                    channel: DeliveryChannel::Sms,
                    config: DeliveryConfig::Server,
                    reason: "twilio:30003".to_string(),
                    label: "Twilio 30003".to_string(),
                    meaning: Some("The phone is off or out of reach.".to_string()),
                    url: Some("https://www.twilio.com/docs/api/errors/30003".to_string()),
                    last_hour: 2,
                    last_day: 6,
                },
                ReasonSummary {
                    channel: DeliveryChannel::Email,
                    config: DeliveryConfig::Project,
                    reason: "smtp:535".to_string(),
                    label: "SMTP 535".to_string(),
                    meaning: Some(
                        "The mail server did not accept the username or the password.".to_string()
                    ),
                    url: Some("/docs/emails/smtp#troubleshooting".to_string()),
                    last_hour: 0,
                    last_day: 3,
                },
                ReasonSummary {
                    channel: DeliveryChannel::Email,
                    config: DeliveryConfig::Server,
                    reason: String::new(),
                    label: String::new(),
                    meaning: None,
                    url: None,
                    last_hour: 0,
                    last_day: 2,
                },
            ]
        );
        assert_eq!(answer.on_call_pages.last_hour.counts.failed, 2);
        assert_eq!(answer.on_call_pages.last_hour.counts.sent, 6);
        assert_eq!(answer.on_call_pages.last_day.counts.failed, 6);
        assert_eq!(
            answer.policy_runs_not_started,
            PolicyRunsNotStarted {
                last_hour: 1,
                last_day: 3
            }
        );
        assert_eq!(
            answer.email_reputation,
            EmailReputation {
                sent: 50,
                bounced: 2,
                complained: 1
            }
        );
    }

    /// The answer in the keys the Admin Dashboard's Delivery page parses
    /// (`NotificationDeliveryAnswer`): `channels[].lastDay.counts`,
    /// `reasons[]`, `onCallPages`, `policyRunsNotStarted`.
    #[test]
    fn the_answer_is_written_in_the_keys_the_page_reads() -> Result<(), serde_json::Error> {
        let read = LedgerRead {
            minutes: vec![minute(
                page(
                    DeliveryChannel::Push,
                    DeliveryOutcome::Failed,
                    "expo:DeviceNotRegistered",
                ),
                1,
                1,
            )],
            hours: vec![hour_count(
                page(
                    DeliveryChannel::Push,
                    DeliveryOutcome::Failed,
                    "expo:DeviceNotRegistered",
                ),
                0,
                1,
            )],
            projects: Vec::new(),
        };
        let json = serde_json::to_value(summarize(&read, now()))?;
        let push = &json["channels"][3];
        assert_eq!(push["channel"], "push");
        assert_eq!(
            push["lastDay"]["counts"],
            serde_json::json!({
                "sent": 0, "failed": 1, "notSent": 0, "delivered": 0,
                "undelivered": 0, "answered": 0, "notAnswered": 0
            })
        );
        assert_eq!(push["lastDay"]["successPercent"], 0.0);
        assert_eq!(
            push["projectsAffected"]["lastDay"],
            serde_json::json!({"server": 0, "project": 0})
        );
        assert_eq!(
            json["channels"][0]["lastDay"]["successPercent"],
            serde_json::Value::Null
        );
        assert_eq!(json["reasons"][0]["config"], "server");
        assert_eq!(json["reasons"][0]["label"], "Expo DeviceNotRegistered");
        assert_eq!(json["reasons"][0]["lastHour"], 1);
        assert_eq!(json["onCallPages"]["lastHour"]["counts"]["failed"], 1);
        assert_eq!(
            json["policyRunsNotStarted"],
            serde_json::json!({"lastHour": 0, "lastDay": 0})
        );
        assert_eq!(
            json["emailReputation"],
            serde_json::json!({"sent": 0, "bounced": 0, "complained": 0})
        );
        assert_eq!(json["isChecked"], true);
        let unchecked = serde_json::to_value(unchecked_answer(now()))?;
        assert_eq!(unchecked["isChecked"], false);
        assert_eq!(unchecked["channels"], serde_json::json!([]));
        assert_eq!(
            unchecked["onCallPages"]["lastDay"]["successPercent"],
            serde_json::Value::Null
        );
        Ok(())
    }

    #[test]
    fn the_support_bundle_keeps_each_of_the_last_24_hours_the_oldest_first() {
        let read = LedgerRead {
            minutes: Vec::new(),
            hours: vec![hour_count(
                page(DeliveryChannel::Call, DeliveryOutcome::Answered, ""),
                2,
                4,
            )],
            projects: Vec::new(),
        };
        let buckets = hour_buckets(&read, now());
        assert_eq!(buckets.len(), 24);
        assert_eq!(buckets[0].hour_start, "2026-12-16T13:00:00.000Z");
        assert_eq!(buckets[23].hour_start, "2026-12-17T12:00:00.000Z");
        assert_eq!(buckets[21].counts.len(), 1);
        assert_eq!(buckets[21].counts[0].count, 4);
        assert_eq!(buckets[21].counts[0].outcome, DeliveryOutcome::Answered);
    }
}
