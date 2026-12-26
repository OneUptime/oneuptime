//! What a sender tells of each message it sends, as the Node release's
//! `NotificationDeliveryMetrics` counted it for OneUptime Health > Delivery
//! (#12948): one message being sent ([`DeliveryDispatch`], `startDispatch`),
//! a message deliberately not sent before it reached its sender
//! ([`count_not_sent`], `recordNotSent`), one that failed before anything was
//! handed to its provider ([`count_failed_before_send`],
//! `recordFailedBeforeSend`), how a message the provider took ended, as the
//! provider said later ([`count_delivery`], `recordDelivery`), an email its
//! recipient marked as spam ([`count_complaint`], `recordComplaint`), and an
//! on-call policy run that never started ([`count_policy_run_not_started`],
//! `OnCallPolicyStartFailures.report`). A run that a later attempt of the
//! record's job may start is not counted yet ([`is_last_attempt`]).
//!
//! Each is counted at once in the ledger this process installed
//! ([`crate::install`]), never waited for, and never failing what it counts. A
//! message handed to a provider, or not, is also recorded in OneUptime's own
//! metrics for whoever runs OneUptime, as `NotificationDispatch.end` recorded
//! it: `notification.send.count`, and how long the provider took,
//! `notification.send.duration`, by channel, provider, whose account, whether
//! it paged someone on call, how it went, where a chat message went and which
//! custom channel took it ([`ou_runtime::app_metrics::notification`]).

use std::future::Future;
use std::time::{Duration, Instant};

use ou_runtime::app_metrics::notification;

use crate::ledger::{record, LedgerRecord};
use crate::provider::{CustomChannelIdentity, DeliveryDestination, DeliveryProvider};
use crate::{reason, DeliveryChannel, DeliveryConfig, DeliveryOutcome, LedgerKey};

/// One message being sent, as its sender tells it (`NotificationDispatch`).
///
/// Started before anything else is done, told what it learns on the way -
/// the provider it picked, whose settings it goes out on, that it was
/// deliberately not sent, that the provider took it, why it failed - and ended
/// once ([`Self::end`]), which counts it, and records it with the time since its
/// start. Of the outcomes, the one marked wins: a send marked sent stays
/// sent when what follows the provider's answer fails (a log row that could
/// not be written), and one marked not sent stays not sent. A send ended with
/// no outcome marked takes the one its end is given. One dropped without an
/// end is not counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryDispatch {
    channel: DeliveryChannel,
    config: DeliveryConfig,
    provider: DeliveryProvider,
    is_on_call_page: bool,
    custom_channel: Option<CustomChannelIdentity>,
    destination: Option<DeliveryDestination>,
    project_id: Option<String>,
    outcome: Option<DeliveryOutcome>,
    /// Why it failed, as a code ([`reason`]); `None` until said.
    failure_reason: Option<String>,
    started_at: Instant,
    is_ended: bool,
}

impl DeliveryDispatch {
    /// A message about to go out on `channel`, through the server's own
    /// settings unless told otherwise (`startDispatch`).
    pub fn start(channel: DeliveryChannel) -> Self {
        Self {
            channel,
            config: DeliveryConfig::Server,
            provider: DeliveryProvider::None,
            is_on_call_page: false,
            custom_channel: None,
            destination: None,
            project_id: None,
            outcome: None,
            failure_reason: None,
            started_at: Instant::now(),
            is_ended: false,
        }
    }

    /// What it is handed to, when known as it starts.
    #[must_use]
    pub fn via(mut self, provider: DeliveryProvider) -> Self {
        self.provider = provider;
        self
    }

    /// What it is handed to, once picked (`setProvider`).
    pub fn set_provider(&mut self, provider: DeliveryProvider) {
        self.provider = provider;
    }

    /// What it is handed to, as said so far: [`DeliveryProvider::None`] until said.
    pub fn provider(&self) -> DeliveryProvider {
        self.provider
    }

    /// Where a Slack, Microsoft Teams or Mattermost message goes, or that a webhook
    /// message goes to a status page subscriber.
    #[must_use]
    pub fn to_destination(mut self, destination: DeliveryDestination) -> Self {
        self.destination = Some(destination);
        self
    }

    /// The custom channel it goes to (`setCustomChannel`).
    #[must_use]
    pub fn to_custom_channel(mut self, custom_channel: Option<CustomChannelIdentity>) -> Self {
        self.custom_channel = custom_channel;
        self
    }

    /// A notification of an on-call page (it has an on-call timeline row).
    #[must_use]
    pub fn on_call_page(mut self, is_on_call_page: bool) -> Self {
        self.is_on_call_page = is_on_call_page;
        self
    }

    /// The project it is sent for, when there is one: how many projects a
    /// failure affects.
    #[must_use]
    pub fn for_project(mut self, project_id: Option<impl ToString>) -> Self {
        self.set_project(project_id);
        self
    }

    /// Whose settings it goes out on.
    #[must_use]
    pub fn on_settings(mut self, config: DeliveryConfig) -> Self {
        self.config = config;
        self
    }

    /// The project it is sent for, once known (`setProjectId`).
    pub fn set_project(&mut self, project_id: Option<impl ToString>) {
        if let Some(project_id) = project_id.map(|id| id.to_string()) {
            if !project_id.is_empty() {
                self.project_id = Some(project_id);
            }
        }
    }

    /// Whose settings it goes out on, once known (`setProvider`'s config).
    pub fn set_config(&mut self, config: DeliveryConfig) {
        self.config = config;
    }

    /// That it goes out on a project's own account (`true`) or the server's own.
    pub fn set_on_project_settings(&mut self, is_project: bool) {
        self.config = if is_project {
            DeliveryConfig::Project
        } else {
            DeliveryConfig::Server
        };
    }

    /// Why the send failed, as its provider's code ([`reason`]): the first one
    /// said is kept, and anything that is not such a code is not
    /// (`setFailureReason`).
    pub fn set_failure_reason(&mut self, code: Option<String>) {
        if self.failure_reason.is_none() {
            if let Some(code) = code.filter(|code| !code.is_empty() && reason::is_kept(code)) {
                self.failure_reason = Some(code);
            }
        }
    }

    /// Why it failed, as said so far.
    pub fn failure_reason(&self) -> Option<&str> {
        self.failure_reason.as_deref()
    }

    /// The provider took it (`markSucceeded`).
    pub fn mark_sent(&mut self) {
        self.outcome = Some(DeliveryOutcome::Sent);
    }

    /// The provider refused it, or was not reached (`markFailed`).
    pub fn mark_failed(&mut self) {
        self.outcome = Some(DeliveryOutcome::Failed);
    }

    /// Deliberately not sent: the project's settings, balance or block, or the
    /// channel off on this server - the settings working, not the server
    /// failing (`markNotSent`).
    pub fn mark_not_sent(&mut self) {
        self.outcome = Some(DeliveryOutcome::NotSent);
    }

    /// The outcome marked so far.
    pub fn outcome(&self) -> Option<DeliveryOutcome> {
        self.outcome
    }

    /// Whether it was counted already.
    pub fn is_ended(&self) -> bool {
        self.is_ended
    }

    /// Counts the send, once: the outcome marked, else `outcome_if_not_marked`,
    /// with the time since it started. A second end counts nothing (`end`).
    pub fn end(&mut self, outcome_if_not_marked: DeliveryOutcome) {
        let took = self.started_at.elapsed();
        self.end_with(outcome_if_not_marked, Some(took));
    }

    /// [`Self::end`] for a send counted once it is over, whose own time is not
    /// known - a post into one of the channels of a message posted in several:
    /// recorded in `notification.send.count` alone.
    pub fn end_untimed(&mut self, outcome_if_not_marked: DeliveryOutcome) {
        self.end_with(outcome_if_not_marked, None);
    }

    fn end_with(&mut self, outcome_if_not_marked: DeliveryOutcome, took: Option<Duration>) {
        if self.is_ended {
            return;
        }
        self.is_ended = true;
        let outcome = self.outcome.unwrap_or(outcome_if_not_marked);
        self.log_send(outcome, self.failure_reason.as_deref());
        self.record_send(outcome, took);
        count(
            self.channel,
            self.config,
            self.is_on_call_page,
            outcome,
            self.failure_reason.clone(),
            self.project_id.clone(),
        );
    }

    /// [`Self::end`] as a send ends: sent when it went out, failed when it did
    /// not - unless an outcome was marked.
    pub fn end_as_sent(&mut self, went_out: bool) {
        self.end(if went_out {
            DeliveryOutcome::Sent
        } else {
            DeliveryOutcome::Failed
        });
    }

    /// Writes to the log that it did not go out, with its channel, which the guide of OneUptime
    /// Health has an administrator search for, and why, as its provider's code: not whom it was
    /// for. An email's own sender says more of it than this.
    fn log_send(&self, outcome: DeliveryOutcome, reason: Option<&str>) {
        if outcome != DeliveryOutcome::Failed || self.channel == DeliveryChannel::Email {
            return;
        }
        tracing::warn!(
            provider = self.provider.as_str(),
            project_id = self.project_id.as_deref(),
            "A notification could not be sent. Its channel: {}. The reason: {}.",
            self.channel.name(),
            reason.unwrap_or("its provider gave none")
        );
    }

    /// Records it in `notification.send.count`, and `took` in
    /// `notification.send.duration` when given (`getDispatchAttributes`). An
    /// outcome that is not a send's records nothing.
    fn record_send(&self, outcome: DeliveryOutcome, took: Option<Duration>) {
        let Some(outcome) = send_outcome(outcome) else {
            return;
        };
        let mut attributes = vec![
            (notification::CHANNEL, self.channel.as_str()),
            (notification::PROVIDER, self.provider.as_str()),
            (notification::PROVIDER_CONFIG, provider_config(self.config)),
            (
                notification::ON_CALL_PAGE,
                if self.is_on_call_page {
                    "true"
                } else {
                    "false"
                },
            ),
            (notification::OUTCOME, outcome),
        ];
        if let Some(custom_channel) = &self.custom_channel {
            attributes.push((notification::CUSTOM_CHANNEL_ID, custom_channel.id.as_str()));
            if let Some(name) = &custom_channel.name {
                attributes.push((notification::CUSTOM_CHANNEL_NAME, name.as_str()));
            }
        }
        if let Some(destination) = self.destination {
            attributes.push((notification::DESTINATION, destination.as_str()));
        }
        notification::SEND_COUNT.add(1.0, &attributes);
        if let Some(took) = took {
            notification::SEND_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
        }
    }
}

/// A send's outcome as the metrics say it (`NotificationDeliveryOutcome`):
/// `None` for one that is no send's.
fn send_outcome(outcome: DeliveryOutcome) -> Option<&'static str> {
    match outcome {
        DeliveryOutcome::Sent => Some("success"),
        DeliveryOutcome::Failed => Some("failure"),
        DeliveryOutcome::NotSent => Some("not_sent"),
        _ => None,
    }
}

/// Whose account as the metrics say it (`NotificationProviderConfig`): the
/// server's own is `global`.
fn provider_config(config: DeliveryConfig) -> &'static str {
    match config {
        DeliveryConfig::Server => "global",
        DeliveryConfig::Project => "project",
    }
}

/// Counts one message in the ledger installed, without waiting.
fn count(
    channel: DeliveryChannel,
    config: DeliveryConfig,
    is_on_call_page: bool,
    outcome: DeliveryOutcome,
    failure_reason: Option<String>,
    project_id: Option<String>,
) {
    record(LedgerRecord {
        key: LedgerKey {
            channel,
            config,
            is_on_call_page,
            outcome,
            reason: failure_reason.unwrap_or_default(),
        },
        project_id,
        at: None,
    });
}

/// A message deliberately not sent before it reached its sender - a blocked
/// project, push turned off on this server, a custom channel with no
/// Enterprise license - counted as such, with no time of its own
/// (`recordNotSent`). `start` is what is known of it, as a send starts.
pub fn count_not_sent(start: DeliveryDispatch) {
    start.record_send(DeliveryOutcome::NotSent, None);
    count(
        start.channel,
        start.config,
        start.is_on_call_page,
        DeliveryOutcome::NotSent,
        None,
        start.project_id,
    );
}

/// A message that failed before anything was handed to its provider - a chat
/// channel that could not be found, a workspace that could not be asked
/// where to post - counted as a failure, with why when the caller knows it,
/// and with no time of its own: `notification.send.duration` is how long
/// providers take (`recordFailedBeforeSend`).
pub fn count_failed_before_send(start: DeliveryDispatch, failure_reason: Option<String>) {
    let failure_reason = failure_reason.filter(|code| reason::is_kept(code));
    start.log_send(DeliveryOutcome::Failed, failure_reason.as_deref());
    start.record_send(DeliveryOutcome::Failed, None);
    count(
        start.channel,
        start.config,
        start.is_on_call_page,
        DeliveryOutcome::Failed,
        failure_reason,
        start.project_id,
    );
}

/// How a message the provider took ended, as the provider tells it later
/// (`NotificationDeliveryStatus`). Final: a message has one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeliveryStatus {
    /// It reached the phone: the carrier's delivery receipt, Apple or Google
    /// took the push.
    Delivered,
    /// It never reached the phone.
    Undelivered,
    /// The provider could not send it at all: it never arrived either.
    Failed,
    /// A call somebody - or their voicemail - picked up.
    Answered,
    /// A call that rang out, or found the line busy or declined.
    NotAnswered,
}

impl DeliveryStatus {
    /// As `notification.delivery.count`'s `outcome` says it (`NotificationDeliveryStatus`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Delivered => "delivered",
            Self::Undelivered => "undelivered",
            Self::Failed => "failed",
            Self::Answered => "answered",
            Self::NotAnswered => "not_answered",
        }
    }

    /// As the counts name it (`LEDGER_OUTCOME_OF_DELIVERY_STATUS`).
    pub fn outcome(self) -> DeliveryOutcome {
        match self {
            Self::Delivered => DeliveryOutcome::Delivered,
            Self::Undelivered | Self::Failed => DeliveryOutcome::Undelivered,
            Self::Answered => DeliveryOutcome::Answered,
            Self::NotAnswered => DeliveryOutcome::NotAnswered,
        }
    }
}

/// A message's final status, as its provider told it - a status callback, a
/// push receipt, a status webhook - with what its sender's own record of it
/// says (`NotificationDeliveryReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryReport {
    pub channel: DeliveryChannel,
    pub config: DeliveryConfig,
    /// The provider that took it, as `notification.send.count` said it.
    pub provider: DeliveryProvider,
    pub is_on_call_page: bool,
    pub status: DeliveryStatus,
    /// How long after the provider took it the message ended so, when that is
    /// known (`timeToStatusInMs`): a push's receipt says nothing of when Apple
    /// or Google took it.
    pub time_to_status: Option<Duration>,
    /// Why it never arrived, as the provider's code ([`reason`]).
    pub failure_reason: Option<String>,
    pub project_id: Option<String>,
}

/// Counts a message's final status (`recordDelivery`), and records it in
/// `notification.delivery.count`, with its time in
/// `notification.delivery.duration` when known, by channel, provider, whose
/// account, whether it paged someone on call and the status
/// (`getDeliveryAttributes`). Its caller counts each message's final status
/// once: on the move of the message's own log row into it, never on every
/// callback.
pub fn count_delivery(report: DeliveryReport) {
    let attributes = [
        (notification::CHANNEL, report.channel.as_str()),
        (notification::PROVIDER, report.provider.as_str()),
        (
            notification::PROVIDER_CONFIG,
            provider_config(report.config),
        ),
        (
            notification::ON_CALL_PAGE,
            if report.is_on_call_page {
                "true"
            } else {
                "false"
            },
        ),
        (notification::OUTCOME, report.status.as_str()),
    ];
    notification::DELIVERY_COUNT.add(1.0, &attributes);
    if let Some(took) = report.time_to_status {
        notification::DELIVERY_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
    }
    count(
        report.channel,
        report.config,
        report.is_on_call_page,
        outcome_of(&report),
        report.failure_reason.filter(|code| reason::is_kept(code)),
        report.project_id,
    );
}

/// What a final status counts as. A failed email is one that its mail service did not deliver, and
/// no bounce: mail services hold an account to the share of its bounces.
fn outcome_of(report: &DeliveryReport) -> DeliveryOutcome {
    match (report.channel, report.status) {
        (DeliveryChannel::Email, DeliveryStatus::Failed) => DeliveryOutcome::GivenUp,
        (_, status) => status.outcome(),
    }
}

/// An email its recipient marked as spam, as the mail service said later
/// (#12950): counted for the server's complaint rate, never as a failure - it
/// arrived (`recordComplaint`).
pub fn count_complaint(
    channel: DeliveryChannel,
    config: DeliveryConfig,
    is_on_call_page: bool,
    project_id: Option<String>,
) {
    count(
        channel,
        config,
        is_on_call_page,
        DeliveryOutcome::Complained,
        None,
        project_id,
    );
}

tokio::task_local! {
    /// Set while a job makes the last of its attempts.
    static LAST_ATTEMPT: ();
}

/// Makes the last `attempt` of a job that starts what a record's server could
/// not: what fails in it is tried by nothing later ([`is_last_attempt`]).
pub async fn as_last_attempt<F: Future>(attempt: F) -> F::Output {
    LAST_ATTEMPT.scope((), attempt).await
}

/// Whether what fails now is tried by nothing later. The on-call policy runs of
/// a record are started as it is created or changed, and by its job after that:
/// one that the job's last attempt cannot start either did not start.
pub fn is_last_attempt() -> bool {
    LAST_ATTEMPT.try_with(|()| ()).is_ok()
}

/// An on-call policy run a new record was to start that never started, so it
/// paged nobody (`OnCallPolicyStartFailures.report`): counted on a channel of
/// its own, as the server's.
pub fn count_policy_run_not_started(project_id: Option<String>) {
    count(
        DeliveryChannel::OnCallPolicy,
        DeliveryConfig::Server,
        true,
        DeliveryOutcome::NotStarted,
        None,
        project_id,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_outcome_marked_wins_and_a_dispatch_ends_once() {
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Sms)
            .on_call_page(true)
            .for_project(Some("6f9619ff-8b86-d011-b42d-00c04fc964ff"));
        dispatch.mark_not_sent();
        dispatch.end(DeliveryOutcome::Failed);
        assert!(dispatch.is_ended());
        assert_eq!(dispatch.outcome(), Some(DeliveryOutcome::NotSent));
        // A second end changes nothing.
        dispatch.mark_sent();
        dispatch.end(DeliveryOutcome::Failed);
        assert!(dispatch.is_ended());
    }

    /// The attributes of a send of `channel` through `provider`.
    fn sent_as<'a>(
        channel: &'a str,
        provider: &'a str,
        config: &'a str,
        on_call_page: &'a str,
        outcome: &'a str,
    ) -> Vec<(&'a str, &'a str)> {
        vec![
            (notification::CHANNEL, channel),
            (notification::PROVIDER, provider),
            (notification::PROVIDER_CONFIG, config),
            (notification::ON_CALL_PAGE, on_call_page),
            (notification::OUTCOME, outcome),
        ]
    }

    #[test]
    fn a_send_is_recorded_once_with_its_provider_account_destination_and_time() {
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Slack)
            .via(DeliveryProvider::Slack)
            .to_destination(DeliveryDestination::Channel)
            .on_settings(DeliveryConfig::Project)
            .on_call_page(true);
        dispatch.mark_sent();
        std::thread::sleep(Duration::from_millis(20));
        dispatch.end(DeliveryOutcome::Failed);
        let mut sent = sent_as("slack", "slack", "project", "true", "success");
        sent.push((notification::DESTINATION, "channel"));
        assert_eq!(notification::SEND_COUNT.sum_of(&sent), 1.0);
        assert_eq!(notification::SEND_DURATION.count_of(&sent), 1);
        assert!(notification::SEND_DURATION.sum_of(&sent) >= 20.0);
        // A second end records nothing.
        dispatch.end(DeliveryOutcome::Failed);
        assert_eq!(notification::SEND_COUNT.sum_of(&sent), 1.0);
    }

    #[test]
    fn a_provider_picked_on_the_way_and_a_custom_channel_are_recorded() {
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Sms);
        assert_eq!(dispatch.provider(), DeliveryProvider::None);
        dispatch.set_provider(DeliveryProvider::SmsAndCallGateway);
        dispatch.end_as_sent(false);
        assert_eq!(
            notification::SEND_COUNT.sum_of(&sent_as(
                "sms",
                "sms_and_call_gateway",
                "global",
                "false",
                "failure"
            )),
            1.0
        );

        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::CustomChannel)
            .via(DeliveryProvider::CustomChannel)
            .to_custom_channel(CustomChannelIdentity::of("cc-1", Some(" Ops pager ")));
        dispatch.end_as_sent(true);
        let mut sent = sent_as(
            "custom_channel",
            "custom_channel",
            "global",
            "false",
            "success",
        );
        sent.push((notification::CUSTOM_CHANNEL_ID, "cc-1"));
        sent.push((notification::CUSTOM_CHANNEL_NAME, "Ops pager"));
        assert_eq!(notification::SEND_COUNT.sum_of(&sent), 1.0);
        assert_eq!(notification::SEND_DURATION.count_of(&sent), 1);
    }

    #[test]
    fn a_message_not_sent_or_failed_before_its_provider_has_no_time_of_its_own() {
        count_not_sent(
            DeliveryDispatch::start(DeliveryChannel::Telegram)
                .on_call_page(true)
                .for_project(Some("p1")),
        );
        let not_sent = sent_as("telegram", "none", "global", "true", "not_sent");
        assert_eq!(notification::SEND_COUNT.sum_of(&not_sent), 1.0);
        assert_eq!(notification::SEND_DURATION.count_of(&not_sent), 0);

        count_failed_before_send(
            DeliveryDispatch::start(DeliveryChannel::MicrosoftTeams)
                .via(DeliveryProvider::MicrosoftTeams)
                .to_destination(DeliveryDestination::DirectMessage),
            Some("slack:channel_not_found".to_string()),
        );
        let mut failed = sent_as(
            "microsoft_teams",
            "microsoft_teams",
            "global",
            "false",
            "failure",
        );
        failed.push((notification::DESTINATION, "direct_message"));
        assert_eq!(notification::SEND_COUNT.sum_of(&failed), 1.0);
        assert_eq!(notification::SEND_DURATION.count_of(&failed), 0);
    }

    #[test]
    fn a_message_that_did_not_go_out_is_in_the_log_with_its_channel() {
        let log = ou_testkit::CapturedLog::default();
        let listening = log.listen();
        let mut refused = DeliveryDispatch::start(DeliveryChannel::WhatsApp)
            .via(DeliveryProvider::MetaWhatsApp)
            .for_project(Some("p1"));
        refused.set_failure_reason(Some("meta:131026".to_string()));
        refused.end_as_sent(false);
        refused.end_as_sent(false);
        count_failed_before_send(DeliveryDispatch::start(DeliveryChannel::Telegram), None);
        // What went out, what was held back on purpose, and an email, whose sender says more.
        DeliveryDispatch::start(DeliveryChannel::WhatsApp).end_as_sent(true);
        count_not_sent(DeliveryDispatch::start(DeliveryChannel::Telegram));
        DeliveryDispatch::start(DeliveryChannel::Email).end_as_sent(false);
        drop(listening);
        assert_eq!(
            log.lines(),
            [
                "WARN A notification could not be sent. Its channel: WhatsApp. The reason: meta:131026. provider=\"meta_whatsapp\" project_id=\"p1\"",
                "WARN A notification could not be sent. Its channel: Telegram. The reason: its provider gave none. provider=\"none\"",
            ]
        );
    }

    #[test]
    fn only_the_first_kept_reason_is_kept() {
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Email);
        dispatch.set_failure_reason(Some("someone@example.com".to_string()));
        assert_eq!(dispatch.failure_reason(), None);
        dispatch.set_failure_reason(Some("smtp:535".to_string()));
        dispatch.set_failure_reason(Some("net:ECONNRESET".to_string()));
        assert_eq!(dispatch.failure_reason(), Some("smtp:535"));
    }

    #[test]
    fn a_final_status_is_recorded_by_its_provider_with_its_time_when_known() {
        count_delivery(DeliveryReport {
            channel: DeliveryChannel::Sms,
            config: DeliveryConfig::Project,
            provider: DeliveryProvider::Telnyx,
            is_on_call_page: true,
            status: DeliveryStatus::Failed,
            time_to_status: Some(Duration::from_millis(1500)),
            failure_reason: None,
            project_id: None,
        });
        let failed = sent_as("sms", "telnyx", "project", "true", "failed");
        assert_eq!(notification::DELIVERY_COUNT.sum_of(&failed), 1.0);
        assert_eq!(notification::DELIVERY_DURATION.count_of(&failed), 1);
        assert_eq!(notification::DELIVERY_DURATION.sum_of(&failed), 1500.0);

        // A push's receipt says nothing of when it was delivered: counted, not timed.
        count_delivery(DeliveryReport {
            channel: DeliveryChannel::Push,
            config: DeliveryConfig::Server,
            provider: DeliveryProvider::PushRelay,
            is_on_call_page: false,
            status: DeliveryStatus::Delivered,
            time_to_status: None,
            failure_reason: None,
            project_id: None,
        });
        let delivered = sent_as("push", "push_relay", "global", "false", "delivered");
        assert_eq!(notification::DELIVERY_COUNT.sum_of(&delivered), 1.0);
        assert_eq!(notification::DELIVERY_DURATION.count_of(&delivered), 0);
        assert_eq!(DeliveryStatus::NotAnswered.as_str(), "not_answered");
    }

    #[test]
    fn a_final_status_is_counted_as_the_ledger_names_it() {
        assert_eq!(
            DeliveryStatus::Failed.outcome(),
            DeliveryOutcome::Undelivered
        );
        assert_eq!(
            DeliveryStatus::Delivered.outcome(),
            DeliveryOutcome::Delivered
        );
        assert_eq!(
            DeliveryStatus::NotAnswered.outcome(),
            DeliveryOutcome::NotAnswered
        );
        assert_eq!(DeliveryStatus::Undelivered.as_str(), "undelivered");
        assert_eq!(
            DeliveryStatus::Undelivered.outcome(),
            DeliveryOutcome::Undelivered
        );
        assert_eq!(DeliveryStatus::Answered.as_str(), "answered");
        assert_eq!(
            DeliveryStatus::Answered.outcome(),
            DeliveryOutcome::Answered
        );
    }

    #[test]
    fn setters_untimed_end_custom_channel_name_and_complaints_cover_all_paths() {
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::CustomChannel)
            .to_custom_channel(CustomChannelIdentity::of("custom-42", Some("Ops Bridge")));
        dispatch.set_project(Some(""));
        dispatch.set_project(Some("6f9619ff-8b86-d011-b42d-00c04fc964ff"));
        dispatch.set_config(DeliveryConfig::Project);
        dispatch.set_on_project_settings(false);
        dispatch.set_on_project_settings(true);
        dispatch.mark_failed();
        assert_eq!(dispatch.outcome(), Some(DeliveryOutcome::Failed));
        dispatch.end_untimed(DeliveryOutcome::Sent);
        assert!(dispatch.is_ended());

        // Ending with a non-send outcome skips notification.send.* metrics cleanly.
        let mut non_send = DeliveryDispatch::start(DeliveryChannel::Email);
        non_send.end(DeliveryOutcome::Delivered);
        assert!(non_send.is_ended());

        // Complaint helper executes cleanly even when no ledger is installed.
        count_complaint(
            DeliveryChannel::Email,
            DeliveryConfig::Server,
            false,
            Some("6f9619ff-8b86-d011-b42d-00c04fc964ff".to_string()),
        );
    }
}
