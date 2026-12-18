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
//! `OnCallPolicyStartFailures.report`).
//!
//! Each is counted at once in the ledger this process installed
//! ([`crate::install`]), never waited for, and never failing what it counts.

use crate::ledger::{record, LedgerRecord};
use crate::{reason, DeliveryChannel, DeliveryConfig, DeliveryOutcome, LedgerKey};

/// One message being sent, as its sender tells it (`NotificationDispatch`).
///
/// Started before anything else is done, told what it learns on the way -
/// whose settings it goes out on, that it was deliberately not sent, that the
/// provider took it, why it failed - and ended once ([`Self::end`]), which
/// counts it. Of the outcomes, the one marked wins: a send marked sent stays
/// sent when what follows the provider's answer fails (a log row that could
/// not be written), and one marked not sent stays not sent. A send ended with
/// no outcome marked takes the one its end is given. One dropped without an
/// end is not counted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryDispatch {
    channel: DeliveryChannel,
    config: DeliveryConfig,
    is_on_call_page: bool,
    project_id: Option<String>,
    outcome: Option<DeliveryOutcome>,
    /// Why it failed, as a code ([`reason`]); `None` until said.
    failure_reason: Option<String>,
    is_ended: bool,
}

impl DeliveryDispatch {
    /// A message about to go out on `channel`, through the server's own
    /// settings unless told otherwise (`startDispatch`).
    pub fn start(channel: DeliveryChannel) -> Self {
        Self {
            channel,
            config: DeliveryConfig::Server,
            is_on_call_page: false,
            project_id: None,
            outcome: None,
            failure_reason: None,
            is_ended: false,
        }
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

    /// Counts the send, once: the outcome marked, else `outcome_if_not_marked`.
    /// A second end counts nothing (`end`).
    pub fn end(&mut self, outcome_if_not_marked: DeliveryOutcome) {
        if self.is_ended {
            return;
        }
        self.is_ended = true;
        let outcome = self.outcome.unwrap_or(outcome_if_not_marked);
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
/// Enterprise license - counted as such (`recordNotSent`).
pub fn count_not_sent(
    channel: DeliveryChannel,
    config: DeliveryConfig,
    is_on_call_page: bool,
    project_id: Option<String>,
) {
    count(
        channel,
        config,
        is_on_call_page,
        DeliveryOutcome::NotSent,
        None,
        project_id,
    );
}

/// A message that failed before anything was handed to its provider - a chat
/// channel that could not be found, a workspace that could not be asked
/// where to post - counted as a failure, with why when the caller knows it
/// (`recordFailedBeforeSend`).
pub fn count_failed_before_send(
    channel: DeliveryChannel,
    config: DeliveryConfig,
    is_on_call_page: bool,
    project_id: Option<String>,
    failure_reason: Option<String>,
) {
    count(
        channel,
        config,
        is_on_call_page,
        DeliveryOutcome::Failed,
        failure_reason.filter(|code| reason::is_kept(code)),
        project_id,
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
    pub is_on_call_page: bool,
    pub status: DeliveryStatus,
    /// Why it never arrived, as the provider's code ([`reason`]).
    pub failure_reason: Option<String>,
    pub project_id: Option<String>,
}

/// Counts a message's final status (`recordDelivery`). Its caller counts each
/// message's final status once: on the move of the message's own log row into
/// it, never on every callback.
pub fn count_delivery(report: DeliveryReport) {
    count(
        report.channel,
        report.config,
        report.is_on_call_page,
        report.status.outcome(),
        report.failure_reason.filter(|code| reason::is_kept(code)),
        report.project_id,
    );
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
    }
}
