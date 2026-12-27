//! The feed entries of an on-call run itself (Node's `OnCallFeedText.getRunStartedMarkdown`,
//! `getRunWaitingMarkdown`, `getRunStatusMarkdown` and `getDirectPageStatusMarkdown`): that a
//! policy started paging, or waits to, and how a run ended - one entry each, written to the
//! feed of the record the run pages about.
//!
//! ```text
//! On-call policy PolicyX started paging.
//! Workflow Escalate outages started on-call policy PolicyX.
//! On-call policy PolicyX is not paging yet. Waiting for working hours. Paging starts Wed 09:00 (UTC).
//! On-call policy PolicyX found nobody on call: schedule Days is in its off hours. Waiting for on-call hours. Paging starts Wed 09:00 (UTC).
//! On-call policy PolicyX started paging early. The alert now matches on-call rule "P1 alerts".
//! On-call policy PolicyX went through every escalation rule and stopped paging.
//! On-call policy PolicyX stopped paging because the incident is acknowledged or resolved.
//! Workflow Escalate outages stopped paging: nobody acknowledged.
//! On-call policy PolicyX stopped with an error.
//! On-call policy PolicyX goes on paging: the incident is no longer acknowledged.
//! ```
//!
//! The statuses a run passes through on its way - scheduled, started, executing - are not
//! news: its start is said once, and every page it sends is an entry of its own
//! ([`super::text`]).

use super::text::DirectPagePager;
use super::text::{as_sentence, direct_page_pager, has_markdown, join, m, md, policy, t, trimmed};
use crate::escalation::{
    RUN_NOBODY_NOTIFIED_MESSAGE, RUN_NOBODY_REACHED_MESSAGE, RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
};
use crate::policy_runs::page_again::ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN;
use ou_markdown::MarkdownText;
use std::collections::HashSet;

/// A run's status: it waits to page (`OnCallDutyPolicyStatus.Waiting`).
pub const RUN_WAITING: &str = "Waiting";
/// It is about to page.
pub const RUN_SCHEDULED: &str = "Scheduled";
/// It started paging.
pub const RUN_STARTED: &str = "Started";
/// It is paging.
pub const RUN_EXECUTING: &str = "Executing";
/// It ended.
pub const RUN_COMPLETED: &str = "Execution Completed";
/// It ended having paged nobody.
pub const RUN_COMPLETED_NO_ONE_NOTIFIED: &str = "Execution Completed - No One Notified";
/// It failed.
pub const RUN_ERROR: &str = "Error";

/// A run that stopped because everybody it paged escalated it
/// (`ON_CALL_POLICY_RUN_EVERYBODY_PASSED_ON_MESSAGE`).
pub const RUN_EVERYBODY_PASSED_ON_MESSAGE: &str =
    "Execution completed: everybody it paged escalated it.";
/// The same ending as runs wrote it before (`LEGACY_ON_CALL_POLICY_RUN_EVERYBODY_PASSED_ON_MESSAGE`).
const LEGACY_RUN_EVERYBODY_PASSED_ON_MESSAGE: &str =
    "Execution completed: everybody it paged passed it on.";
/// Who can put right a run whose levels had nobody to page
/// (`ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_FIX`).
pub const RUN_NOBODY_NOTIFIED_FIX: &str = "This policy's owners should add responders to its escalation rules, or check who is on call in its schedules.";
/// Why a run paged nobody whose levels had somebody to page: each of them has an entry above.
const RUN_NOBODY_REACHED_WHY: &str =
    "Nobody it pages could be reached. Each person's own entry says why.";
/// A run that paged nobody, as runs wrote it before
/// (`LEGACY_ON_CALL_POLICY_RUN_NOBODY_NOTIFIED_MESSAGE`).
const LEGACY_RUN_NOBODY_NOTIFIED_MESSAGE: &str = "Execution completed, but no one was notified. Every escalation rule in this policy reached no one - usually because the on-call schedules it targets had nobody on call.";
/// How a run, or a person's page, that names no incident, alert or episode ends
/// (`ON_CALL_PAGE_NAMES_NO_RECORD_MESSAGE`).
pub const PAGE_NAMES_NO_RECORD_MESSAGE: &str =
    "Execution completed because this page names no incident, alert or episode.";
/// How a run that stopped because its record was handled says so
/// (`ON_CALL_POLICY_RUN_RECORD_HANDLED_MESSAGE_START`): "Execution completed because incident
/// is acknowledged or resolved."
pub const RUN_RECORD_HANDLED_MESSAGE_START: &str = "Execution completed because ";
/// How a run that waited, and whose record was handled first, says so
/// (`ON_CALL_POLICY_RUN_ENDED_WHILE_WAITING_MESSAGE_START`): "Execution completed without
/// paging because alert is acknowledged or resolved."
pub const RUN_ENDED_WHILE_WAITING_MESSAGE_START: &str =
    "Execution completed without paging because ";

/// "Execution completed because incident is acknowledged or resolved."
/// (`getOnCallPolicyRunRecordHandledMessage`).
pub fn run_record_handled_message(noun: &str) -> String {
    format!("{RUN_RECORD_HANDLED_MESSAGE_START}{noun} is acknowledged or resolved.")
}

/// "Execution completed because incident is resolved." (`getOnCallPolicyRunRecordResolvedMessage`).
pub fn run_record_resolved_message(noun: &str) -> String {
    format!("{RUN_RECORD_HANDLED_MESSAGE_START}{noun} is resolved.")
}

/// "Execution completed without paging because alert is acknowledged or resolved."
/// (`getOnCallPolicyRunEndedWhileWaitingMessage`).
pub fn run_ended_while_waiting_message(noun: &str) -> String {
    format!("{RUN_ENDED_WHILE_WAITING_MESSAGE_START}{noun} is acknowledged or resolved.")
}

/// Whether a run ended because everybody it paged escalated it, in either words
/// (`isOnCallPolicyRunEverybodyPassedOnMessage`).
pub(crate) fn is_everybody_passed_on(message: &str) -> bool {
    message == RUN_EVERYBODY_PASSED_ON_MESSAGE || message == LEGACY_RUN_EVERYBODY_PASSED_ON_MESSAGE
}

/// Whether a run ended having paged nobody at all, in either words
/// (`isOnCallPolicyRunNobodyNotifiedMessage`).
fn is_nobody_notified(message: &str) -> bool {
    message == RUN_NOBODY_NOTIFIED_MESSAGE || message == LEGACY_RUN_NOBODY_NOTIFIED_MESSAGE
}

/// Maximum length of a single rule name inside [`get_on_call_policy_run_started_early_reason`]
/// (`STARTED_EARLY_RULE_NAME_MAX_LENGTH`).
const STARTED_EARLY_RULE_NAME_MAX_LENGTH: usize = 150;

/// Why a waiting run started paging early after its record changed
/// (`OnCallDutyPolicyRunWait.getOnCallPolicyRunStartedEarlyReason`):
///
/// - `"The alert now matches on-call rule \"P1 alerts\", which pages right away."`
/// - `"The incident now matches on-call rules \"P1\" and \"Payments\", which page right away."`
/// - `"The alert now matches on-call rules \"R1\", \"R2\" and 1 more, which page right away."`
pub fn get_on_call_policy_run_started_early_reason(
    record_kind: &str,
    rule_names: &[String],
) -> String {
    let subject = match record_kind {
        "alert" => "The alert".to_string(),
        "incident" => "The incident".to_string(),
        "alert episode" => "The alert episode".to_string(),
        "incident episode" => "The incident episode".to_string(),
        other => format!("The {other}"),
    };
    let mut seen: HashSet<String> = HashSet::new();
    let mut quoted: Vec<String> = Vec::new();
    for raw in rule_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let clipped = if trimmed.chars().count() > STARTED_EARLY_RULE_NAME_MAX_LENGTH {
            let prefix: String = trimmed
                .chars()
                .take(STARTED_EARLY_RULE_NAME_MAX_LENGTH - 1)
                .collect();
            format!("{prefix}…")
        } else {
            trimmed.to_string()
        };
        if seen.insert(clipped.clone()) {
            quoted.push(format!("\"{clipped}\""));
        }
    }
    match quoted.len() {
        0 => format!("{subject} now matches an on-call rule that pages right away."),
        1 => format!(
            "{subject} now matches on-call rule {}, which pages right away.",
            quoted[0]
        ),
        2 => format!(
            "{subject} now matches on-call rules {} and {}, which page right away.",
            quoted[0], quoted[1]
        ),
        n => format!(
            "{subject} now matches on-call rules {}, {} and {} more, which page right away.",
            quoted[0],
            quoted[1],
            n - 2
        ),
    }
}

/// A timeout in English words (`describeOnCallAcknowledgementTimeout`):
/// `"30 minutes"`, `"1 minute"`, `"1 hour"`, `"1 hour 30 minutes"`, `"24 hours"`.
pub fn describe_acknowledgement_timeout(minutes: i64) -> String {
    let whole = minutes.max(0);
    let hours = whole / 60;
    let rest = whole % 60;
    let minutes_text = if rest == 1 {
        "1 minute".to_string()
    } else {
        format!("{rest} minutes")
    };
    if hours == 0 {
        return minutes_text;
    }
    let hours_text = if hours == 1 {
        "1 hour".to_string()
    } else {
        format!("{hours} hours")
    };
    if rest == 0 {
        hours_text
    } else {
        format!("{hours_text} {minutes_text}")
    }
}

/// Which page again of how many (`getOnCallPageAgainPlace`): `"1 of 5"`.
fn page_again_place(page_again_number: i64) -> String {
    format!("{page_again_number} of {ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN}")
}

/// Which page again of how many, saying so when it is the last (`getOnCallPageAgainPlaceWithLast`):
/// `"1 of 5"`, `"5 of 5, the last time"`.
pub fn page_again_place_with_last(page_again_number: i64) -> String {
    let place = page_again_place(page_again_number);
    if page_again_number >= ON_CALL_ACKNOWLEDGEMENT_TIMEOUT_MAX_PAGES_AGAIN {
        format!("{place}, the last time")
    } else {
        place
    }
}

/// How the status message of a page again starts
/// (`ON_CALL_PAGE_AGAIN_STATUS_MESSAGE_START`).
pub(crate) const PAGE_AGAIN_MESSAGE_START: &str = "Paging again (";

/// What a page again says while it pages (`getOnCallPageAgainStatusMessage`):
/// `"Paging again (1 of 5): still not resolved 30 minutes after it was acknowledged."` The
/// Dashboard reads it back, to say it in the reader's language.
pub(crate) fn page_again_status_message(page_again_number: i64, minutes: i64) -> String {
    let place = page_again_place(page_again_number);
    let after = describe_acknowledgement_timeout(minutes);
    format!(
        "{PAGE_AGAIN_MESSAGE_START}{place}): still not resolved {after} after it was acknowledged."
    )
}

/// Input to [`run_paged_again_markdown`] (`OnCallFeedText.getRunPagedAgainMarkdown`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunPagedAgainFeedTextInput {
    /// The policy, as a link to it in the Dashboard.
    pub policy_link: MarkdownText,
    /// Which page again, starting at 1.
    pub page_again_number: i64,
    /// The policy's acknowledgement timeout in minutes.
    pub minutes: i64,
    /// `"incident"`, `"alert"`, `"incident episode"`, or `"alert episode"`.
    pub record_kind: String,
    /// Who acknowledged it last, as a Markdown link to them, when somebody did.
    pub acknowledged_by: Option<MarkdownText>,
}

/// A page again, as it starts (`OnCallFeedText.getRunPagedAgainMarkdown`):
/// `"On-call policy **PolicyX** is paging again (1 of 5): the incident is still not resolved 30 minutes after **[Ana Lopez](...)** acknowledged it."`
pub fn run_paged_again_markdown(input: &RunPagedAgainFeedTextInput) -> String {
    let place = page_again_place_with_last(input.page_again_number);
    let after = describe_acknowledgement_timeout(input.minutes);
    let kind_trimmed = input.record_kind.trim();
    let record_kind = if kind_trimmed.is_empty() {
        "record"
    } else {
        kind_trimmed
    };
    let acknowledged = match input.acknowledged_by.as_ref() {
        Some(who) if has_markdown(Some(who)) => md(&["**", "** acknowledged it"], &[m(who)]),
        _ => md(&["it was acknowledged"], &[]),
    };
    md(
        &[
            "",
            " is paging again (",
            "): the ",
            " is still not resolved ",
            " after ",
            ".",
        ],
        &[
            m(&policy(&input.policy_link, false)),
            t(&place),
            t(record_kind),
            t(&after),
            m(&acknowledged),
        ],
    )
    .to_string()
}

/// A run starting (`getRunStartedMarkdown`'s input).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunStartedFeedTextInput {
    /// The policy, as a link to it in the Dashboard.
    pub policy_link: MarkdownText,
    /// A person started it by hand: the sentence follows their name in the feed.
    pub is_started_by_someone: bool,
    /// The workflow whose step started it.
    pub started_by_workflow_name: Option<String>,
    /// Why a run that waited started before its moment.
    pub started_early_reason: Option<String>,
    /// An observer's page: its people are kept informed.
    pub is_observer_page: bool,
}

/// A run that waits to page, as it is created (`getRunWaitingMarkdown`'s input).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunWaitingFeedTextInput {
    /// The policy, as a link to it in the Dashboard.
    pub policy_link: MarkdownText,
    /// A person started it by hand.
    pub is_started_by_someone: bool,
    /// The workflow whose step started it.
    pub started_by_workflow_name: Option<String>,
    /// Why it waits and until when: the run's status message.
    pub waiting_message: Option<String>,
    /// An observer's page: it will page as observers.
    pub is_observer_page: bool,
}

/// Where a policy's run stands (`OnCallRunStatusFeedTextInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunStatusFeedTextInput {
    /// The run's status, in Node's words.
    pub status: String,
    /// The policy, as a link to it in the Dashboard.
    pub policy_link: MarkdownText,
    /// What the run says about where it stands: why it ended, the error.
    pub status_message: Option<String>,
}

/// Where a direct page stands (`OnCallDirectPageStatusFeedTextInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPageStatusFeedTextInput {
    /// The run's status, in Node's words.
    pub status: String,
    /// Who started the page.
    pub pager: DirectPagePager,
    /// What the run says about where it stands.
    pub status_message: Option<String>,
}

/// A run that goes on ([`run_goes_on_markdown`]'s input).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunGoesOnFeedTextInput {
    /// The policy, as a link to it in the Dashboard; none for a direct page.
    pub policy_link: Option<MarkdownText>,
    /// Who started a direct page.
    pub pager: DirectPagePager,
    /// It has not paged yet, and goes on waiting for its moment.
    pub is_waiting: bool,
    /// `"incident"`, `"alert"`, `"incident episode"`, or `"alert episode"`.
    pub record_kind: String,
    /// The state that is gone had resolved the record; else it had acknowledged it.
    pub was_resolved: bool,
}

/// " as observers", for an observer's page.
fn as_observers(is_observer_page: bool) -> MarkdownText {
    if is_observer_page {
        md(&[" as observers"], &[])
    } else {
        MarkdownText::default()
    }
}

/// A run starting (`OnCallFeedText.getRunStartedMarkdown`). Started by hand, the sentence
/// follows the person's name in the feed ("started on-call policy PolicyX."); by a workflow's
/// step, it names the workflow; a run that waited and started before its moment says why.
pub fn run_started_markdown(input: &RunStartedFeedTextInput) -> String {
    let observers = as_observers(input.is_observer_page);
    let link = &input.policy_link;
    if input.is_started_by_someone {
        return md(
            &["started on-call policy **", "**", "."],
            &[m(link), m(&observers)],
        )
        .to_string();
    }
    let workflow_name = trimmed(input.started_by_workflow_name.as_ref());
    if !workflow_name.is_empty() {
        return md(
            &["Workflow **", "** started on-call policy **", "**", "."],
            &[t(workflow_name), m(link), m(&observers)],
        )
        .to_string();
    }
    let reason = trimmed(input.started_early_reason.as_ref());
    let policy = policy(link, false);
    if !reason.is_empty() {
        return join(
            &[
                md(
                    &["", " started paging", " early."],
                    &[m(&policy), m(&observers)],
                ),
                as_sentence(reason),
            ],
            " ",
        )
        .to_string();
    }
    md(&["", " started paging", "."], &[m(&policy), m(&observers)]).to_string()
}

/// A run that waits to page, as it is created (`OnCallFeedText.getRunWaitingMarkdown`): "On-call
/// policy PolicyX is not paging yet." and the run's status message, which says why and until
/// when. Started by a person or a workflow, it reads as a start does, then says it waits.
pub fn run_waiting_markdown(input: &RunWaitingFeedTextInput) -> String {
    let observers = as_observers(input.is_observer_page);
    let link = &input.policy_link;
    let workflow_name = trimmed(input.started_by_workflow_name.as_ref());
    let mut sentences = vec![if input.is_started_by_someone {
        md(
            &["started on-call policy **", "**", ". It is not paging yet."],
            &[m(link), m(&observers)],
        )
    } else if !workflow_name.is_empty() {
        md(
            &[
                "Workflow **",
                "** started on-call policy **",
                "**",
                ". It is not paging yet.",
            ],
            &[t(workflow_name), m(link), m(&observers)],
        )
    } else {
        md(
            &["", " is not paging", " yet."],
            &[m(&policy(link, false)), m(&observers)],
        )
    }];
    let message = trimmed(input.waiting_message.as_ref());
    if !message.is_empty() {
        sentences.push(as_sentence(message));
    }
    join(&sentences, " ").to_string()
}

/// A run that reached nobody, held until its policy's `schedule` begins its on-call hours
/// (`OnCallFeedText.getRunHeldForOnCallHoursMarkdown`): that nobody is on call, and the run's
/// status message, which says until when it waits.
pub fn run_held_for_on_call_hours_markdown(
    policy_link: &MarkdownText,
    schedule: &str,
    waiting_message: &str,
) -> String {
    let found_nobody = md(
        &[
            "",
            " found nobody on call: schedule **",
            "** is in its off hours.",
        ],
        &[m(&policy(policy_link, false)), t(schedule)],
    );
    join(&[found_nobody, as_sentence(waiting_message)], " ").to_string()
}

/// Why a page was not held for OneUptime AI though its on-call rule would have let it respond
/// first (`AiFirstResponder.sayWhyNotHeld`).
pub fn page_not_held_for_ai_markdown(reason: &str) -> String {
    md(
        &[
            "**OneUptime AI did not hold this page.** ",
            " The on-call policies paged right away.",
        ],
        &[t(reason)],
    )
    .to_string()
}

/// A run that goes on, because the state that had ended it was deleted from its record's state
/// timeline (#17698): "On-call policy PolicyX goes on paging: the incident is no longer
/// acknowledged."
pub fn run_goes_on_markdown(input: &RunGoesOnFeedTextInput) -> String {
    let goes_on = match &input.policy_link {
        Some(link) if input.is_waiting => md(
            &["", " goes on waiting to page"],
            &[m(&policy(link, false))],
        ),
        Some(link) => md(&["", " goes on paging"], &[m(&policy(link, false))]),
        None => {
            let pager = direct_page_pager(&input.pager, false);
            if is_started_by_person(&input.pager) {
                md(&["The page from ", " goes on"], &[m(&pager)])
            } else {
                md(&["", " goes on paging"], &[m(&pager)])
            }
        }
    };
    let state = if input.was_resolved {
        "resolved"
    } else {
        "acknowledged"
    };
    md(
        &["", ": the ", " is no longer ", "."],
        &[m(&goes_on), t(&input.record_kind), t(state)],
    )
    .to_string()
}

/// Whether a run's new status is news for its record's feed (`isRunStatusFeedNews`): how it
/// ended - it stopped, paged nobody, or failed - never a status it passes through on its way.
pub fn is_run_status_feed_news(status: Option<&str>) -> bool {
    status.is_some_and(|status| {
        !status.is_empty()
            && ![RUN_WAITING, RUN_SCHEDULED, RUN_STARTED, RUN_EXECUTING].contains(&status)
    })
}

/// How a policy's run that ended says so (`getRunStatusSentences`): the fixed words the run was
/// given as it ended, read back into a sentence; any other message kept after it.
fn run_status_sentences(input: &RunStatusFeedTextInput) -> Vec<MarkdownText> {
    let policy = policy(&input.policy_link, false);
    let message = trimmed(input.status_message.as_ref());
    let with_message = |first: MarkdownText| {
        let mut sentences = vec![first];
        if !message.is_empty() {
            sentences.push(as_sentence(message));
        }
        sentences
    };
    let said = |literals: &[&str]| md(literals, &[m(&policy)]);
    match input.status.as_str() {
        RUN_WAITING => with_message(said(&["", " is not paging yet."])),
        RUN_SCHEDULED => vec![said(&["", " is scheduled to start paging."])],
        RUN_STARTED => vec![said(&["", " started paging."])],
        RUN_EXECUTING => with_message(said(&["", " is paging."])),
        RUN_COMPLETED => {
            if message == RUN_WENT_THROUGH_EVERY_RULE_MESSAGE {
                return vec![said(&[
                    "",
                    " went through every escalation rule and stopped paging.",
                ])];
            }
            // It waited to page, and its record was handled first: it never paged.
            if let Some(why) = message.strip_prefix(RUN_ENDED_WHILE_WAITING_MESSAGE_START) {
                return vec![md(
                    &["", " did not page anyone because the ", ""],
                    &[m(&policy), m(&as_sentence(why.trim()))],
                )];
            }
            if is_everybody_passed_on(message) {
                return vec![said(&[
                    "",
                    " stopped paging: everybody it paged escalated it, and nobody was left to page.",
                ])];
            }
            if let Some(why) = message.strip_prefix(RUN_RECORD_HANDLED_MESSAGE_START) {
                return vec![md(
                    &["", " stopped paging because the ", ""],
                    &[m(&policy), m(&as_sentence(why.trim()))],
                )];
            }
            with_message(said(&["", " stopped paging."]))
        }
        // No level had anybody to page: who can put that right. Or nobody was reached: why.
        RUN_COMPLETED_NO_ONE_NOTIFIED => {
            let first = said(&["", " went through every escalation rule and paged nobody."]);
            if is_nobody_notified(message) {
                vec![first, as_sentence(RUN_NOBODY_NOTIFIED_FIX)]
            } else if message == RUN_NOBODY_REACHED_MESSAGE {
                vec![first, as_sentence(RUN_NOBODY_REACHED_WHY)]
            } else {
                with_message(first)
            }
        }
        RUN_ERROR => with_message(said(&["", " stopped with an error."])),
        other => with_message(md(&["", " is now **", "**."], &[m(&policy), t(other)])),
    }
}

/// Where a policy's run stands now (`OnCallFeedText.getRunStatusMarkdown`).
pub fn run_status_markdown(input: &RunStatusFeedTextInput) -> String {
    join(&run_status_sentences(input), "\n\n").to_string()
}

/// Whether a person started a direct page, and not a workflow's step.
fn is_started_by_person(pager: &DirectPagePager) -> bool {
    trimmed(pager.workflow_name.as_ref()).is_empty() && has_markdown(pager.started_by_user.as_ref())
}

/// How a direct page that ended says so (`getDirectPageStatusSentences`). A page a person
/// started is "The page from **Simon Lee**"; a workflow's names the workflow.
fn direct_page_status_sentences(input: &DirectPageStatusFeedTextInput) -> Vec<MarkdownText> {
    let pager = direct_page_pager(&input.pager, false);
    let message = trimmed(input.status_message.as_ref());
    let with_message = |first: MarkdownText| {
        let mut sentences = vec![first];
        if !message.is_empty() {
            sentences.push(as_sentence(message));
        }
        sentences
    };
    let is_started_by_person = is_started_by_person(&input.pager);
    let stopped = if is_started_by_person {
        md(&["The page from ", " stopped"], &[m(&pager)])
    } else {
        md(&["", " stopped paging"], &[m(&pager)])
    };
    match input.status.as_str() {
        RUN_SCHEDULED => vec![md(&["", " is about to page."], &[m(&pager)])],
        RUN_STARTED => vec![md(&["", " started paging."], &[m(&pager)])],
        RUN_EXECUTING => with_message(md(&["", " is paging."], &[m(&pager)])),
        RUN_COMPLETED => {
            // Everybody's notifications went out, and nobody acknowledged.
            if message == RUN_WENT_THROUGH_EVERY_RULE_MESSAGE {
                return vec![md(&["", ": nobody acknowledged."], &[m(&stopped)])];
            }
            if is_everybody_passed_on(message) {
                return vec![md(
                    &[
                        "",
                        ": everybody it paged escalated it, and nobody was left to page.",
                    ],
                    &[m(&stopped)],
                )];
            }
            if let Some(why) = message.strip_prefix(RUN_RECORD_HANDLED_MESSAGE_START) {
                return vec![md(
                    &["", " because the ", ""],
                    &[m(&stopped), m(&as_sentence(why.trim()))],
                )];
            }
            with_message(md(&["", "."], &[m(&stopped)]))
        }
        // Each target's own entry says why it was not paged.
        RUN_COMPLETED_NO_ONE_NOTIFIED => vec![md(&["", " paged nobody."], &[m(&pager)])],
        RUN_ERROR => with_message(if is_started_by_person {
            md(&["The page from ", " stopped with an error."], &[m(&pager)])
        } else {
            md(&["", " stopped with an error."], &[m(&pager)])
        }),
        other => with_message(md(&["", " is now **", "**."], &[m(&pager), t(other)])),
    }
}

/// Where a direct page stands now (`OnCallFeedText.getDirectPageStatusMarkdown`).
pub fn direct_page_status_markdown(input: &DirectPageStatusFeedTextInput) -> String {
    join(&direct_page_status_sentences(input), "\n\n").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_markdown::{FeedMarkdown, MarkdownArg};

    fn link() -> MarkdownText {
        FeedMarkdown::link(
            MarkdownArg::Text("Payments"),
            "https://oneuptime.example.com/dashboard/p/on-call-duty/policies/x",
        )
    }

    fn status(status: &str, message: &str) -> String {
        run_status_markdown(&RunStatusFeedTextInput {
            status: status.to_string(),
            policy_link: link(),
            status_message: Some(message.to_string()),
        })
    }

    fn direct(status: &str, pager: DirectPagePager, message: &str) -> String {
        direct_page_status_markdown(&DirectPageStatusFeedTextInput {
            status: status.to_string(),
            pager,
            status_message: Some(message.to_string()),
        })
    }

    #[test]
    fn a_run_start_is_told_as_node_tells_it() {
        let policy = link().to_string();
        let started = |someone: bool, workflow: Option<&str>, early: Option<&str>, obs: bool| {
            run_started_markdown(&RunStartedFeedTextInput {
                policy_link: link(),
                is_started_by_someone: someone,
                started_by_workflow_name: workflow.map(str::to_string),
                started_early_reason: early.map(str::to_string),
                is_observer_page: obs,
            })
        };
        assert_eq!(
            started(false, None, None, false),
            format!("On-call policy **{policy}** started paging.")
        );
        assert_eq!(
            started(false, None, None, true),
            format!("On-call policy **{policy}** started paging as observers.")
        );
        assert_eq!(
            started(true, Some("Escalate"), None, false),
            format!("started on-call policy **{policy}**.")
        );
        assert_eq!(
            started(false, Some(" Escalate outages "), None, true),
            format!(
                "Workflow **Escalate outages** started on-call policy **{policy}** as observers."
            )
        );
        assert_eq!(
            started(false, None, Some("The alert now matches a rule"), false),
            format!(
                "On-call policy **{policy}** started paging early. The alert now matches a rule."
            )
        );
    }

    #[test]
    fn a_run_that_goes_on_says_which_state_is_gone() {
        let policy = link().to_string();
        let goes_on = |policy_link: Option<MarkdownText>, pager: DirectPagePager, was_resolved| {
            run_goes_on_markdown(&RunGoesOnFeedTextInput {
                policy_link,
                pager,
                is_waiting: false,
                record_kind: "alert episode".to_string(),
                was_resolved,
            })
        };
        let nobody = DirectPagePager::default();
        assert_eq!(
            goes_on(Some(link()), nobody.clone(), false),
            format!(
                "On-call policy **{policy}** goes on paging: the alert episode is no longer acknowledged."
            )
        );
        assert_eq!(
            run_goes_on_markdown(&RunGoesOnFeedTextInput {
                policy_link: Some(link()),
                is_waiting: true,
                record_kind: "incident".to_string(),
                was_resolved: true,
                ..RunGoesOnFeedTextInput::default()
            }),
            format!(
                "On-call policy **{policy}** goes on waiting to page: the incident is no longer resolved."
            )
        );
        let person = DirectPagePager {
            workflow_name: None,
            started_by_user: Some(FeedMarkdown::link(
                MarkdownArg::Text("Simon Lee"),
                "https://oneuptime.example.com/dashboard/p/settings/users/1",
            )),
        };
        assert_eq!(
            goes_on(None, person, true),
            "The page from **[Simon Lee](https://oneuptime.example.com/dashboard/p/settings/users/1)** goes on: the alert episode is no longer resolved."
        );
        let workflow = DirectPagePager {
            workflow_name: Some("Page SRE".to_string()),
            started_by_user: None,
        };
        assert_eq!(
            goes_on(None, workflow, false),
            "Workflow **Page SRE** goes on paging: the alert episode is no longer acknowledged."
        );
    }

    #[test]
    fn a_run_wait_is_told_with_its_message() {
        let policy = link().to_string();
        let waiting = |someone: bool, workflow: Option<&str>, message: &str| {
            run_waiting_markdown(&RunWaitingFeedTextInput {
                policy_link: link(),
                is_started_by_someone: someone,
                started_by_workflow_name: workflow.map(str::to_string),
                waiting_message: Some(message.to_string()),
                is_observer_page: false,
            })
        };
        assert_eq!(
            waiting(false, None, "Waiting. Paging starts Wed 09:00 (UTC)."),
            format!(
                "On-call policy **{policy}** is not paging yet. Waiting. Paging starts Wed 09:00 (UTC)."
            )
        );
        assert_eq!(
            waiting(true, None, ""),
            format!("started on-call policy **{policy}**. It is not paging yet.")
        );
        assert_eq!(
            waiting(false, Some("Page SRE"), "Held"),
            format!("Workflow **Page SRE** started on-call policy **{policy}**. It is not paging yet. Held.")
        );
    }

    #[test]
    fn only_a_runs_ending_is_news() {
        for passing in ["Waiting", "Scheduled", "Started", "Executing", ""] {
            assert!(!is_run_status_feed_news(Some(passing)), "{passing}");
        }
        assert!(!is_run_status_feed_news(None));
        for ending in [RUN_COMPLETED, RUN_COMPLETED_NO_ONE_NOTIFIED, RUN_ERROR] {
            assert!(is_run_status_feed_news(Some(ending)), "{ending}");
        }
    }

    #[test]
    fn a_policys_run_ending_is_told_in_nodes_words() {
        let policy = link().to_string();
        assert_eq!(
            status(RUN_COMPLETED, RUN_WENT_THROUGH_EVERY_RULE_MESSAGE),
            format!("On-call policy **{policy}** went through every escalation rule and stopped paging.")
        );
        assert_eq!(
            status(RUN_COMPLETED, &run_record_handled_message("incident")),
            format!("On-call policy **{policy}** stopped paging because the incident is acknowledged or resolved.")
        );
        assert_eq!(
            status(RUN_COMPLETED, &run_ended_while_waiting_message("alert")),
            format!("On-call policy **{policy}** did not page anyone because the alert is acknowledged or resolved.")
        );
        assert_eq!(
            status(RUN_COMPLETED, RUN_EVERYBODY_PASSED_ON_MESSAGE),
            format!("On-call policy **{policy}** stopped paging: everybody it paged escalated it, and nobody was left to page.")
        );
        assert_eq!(
            status(RUN_COMPLETED, "Acknowledged via phone keypad."),
            format!(
                "On-call policy **{policy}** stopped paging.\n\nAcknowledged via phone keypad."
            )
        );
        assert_eq!(
            status(RUN_COMPLETED_NO_ONE_NOTIFIED, RUN_NOBODY_NOTIFIED_MESSAGE),
            format!("On-call policy **{policy}** went through every escalation rule and paged nobody.\n\n{RUN_NOBODY_NOTIFIED_FIX}")
        );
        assert_eq!(
            status(RUN_COMPLETED_NO_ONE_NOTIFIED, RUN_NOBODY_REACHED_MESSAGE),
            format!("On-call policy **{policy}** went through every escalation rule and paged nobody.\n\nNobody it pages could be reached. Each person's own entry says why.")
        );
        assert_eq!(
            status(RUN_ERROR, "Policy Execution timed out"),
            format!(
                "On-call policy **{policy}** stopped with an error.\n\nPolicy Execution timed out."
            )
        );
        assert_eq!(
            status("Paused", ""),
            format!("On-call policy **{policy}** is now **Paused**.")
        );
    }

    #[test]
    fn a_direct_pages_ending_names_who_started_it() {
        let workflow = DirectPagePager {
            workflow_name: Some("Escalate outages".to_string()),
            started_by_user: None,
        };
        let person = DirectPagePager {
            workflow_name: None,
            started_by_user: Some(md(&["[Simon Lee](https://x/u)"], &[])),
        };
        assert_eq!(
            direct(
                RUN_COMPLETED,
                workflow.clone(),
                RUN_WENT_THROUGH_EVERY_RULE_MESSAGE
            ),
            "Workflow **Escalate outages** stopped paging: nobody acknowledged."
        );
        assert_eq!(
            direct(RUN_COMPLETED, person.clone(), &run_record_handled_message("alert")),
            "The page from **[Simon Lee](https://x/u)** stopped because the alert is acknowledged or resolved."
        );
        assert_eq!(
            direct(RUN_ERROR, person, "Paging timed out."),
            "The page from **[Simon Lee](https://x/u)** stopped with an error.\n\nPaging timed out."
        );
        assert_eq!(
            direct(RUN_ERROR, workflow.clone(), ""),
            "Workflow **Escalate outages** stopped with an error."
        );
        assert_eq!(
            direct(RUN_COMPLETED_NO_ONE_NOTIFIED, workflow, "x"),
            "Workflow **Escalate outages** paged nobody."
        );
        assert_eq!(
            direct(RUN_COMPLETED, DirectPagePager::default(), "Done"),
            "OneUptime stopped paging.\n\nDone."
        );
    }

    #[test]
    fn started_early_reason_and_paged_again_match_node_wording() {
        assert_eq!(
            get_on_call_policy_run_started_early_reason("alert", &[]),
            "The alert now matches an on-call rule that pages right away."
        );
        assert_eq!(
            get_on_call_policy_run_started_early_reason("alert", &["P1 alerts".to_string()]),
            "The alert now matches on-call rule \"P1 alerts\", which pages right away."
        );
        assert_eq!(
            get_on_call_policy_run_started_early_reason(
                "incident",
                &[
                    "P1".to_string(),
                    "Payments".to_string(),
                    "P1".to_string(),
                ],
            ),
            "The incident now matches on-call rules \"P1\" and \"Payments\", which page right away."
        );
        assert_eq!(
            get_on_call_policy_run_started_early_reason(
                "alert episode",
                &["R1".to_string(), "R2".to_string(), "R3".to_string()],
            ),
            "The alert episode now matches on-call rules \"R1\", \"R2\" and 1 more, which page right away."
        );

        assert_eq!(describe_acknowledgement_timeout(1), "1 minute");
        assert_eq!(describe_acknowledgement_timeout(30), "30 minutes");
        assert_eq!(describe_acknowledgement_timeout(60), "1 hour");
        assert_eq!(describe_acknowledgement_timeout(90), "1 hour 30 minutes");
        assert_eq!(describe_acknowledgement_timeout(1440), "24 hours");

        let policy_link = md(&["[Payments](https://x/p)"], &[]);
        let ana = md(&["[Ana Lopez](https://x/u)"], &[]);
        assert_eq!(
            run_paged_again_markdown(&RunPagedAgainFeedTextInput {
                policy_link: policy_link.clone(),
                page_again_number: 1,
                minutes: 30,
                record_kind: "incident".to_string(),
                acknowledged_by: Some(ana),
            }),
            "On-call policy **[Payments](https://x/p)** is paging again (1 of 5): the incident is still not resolved 30 minutes after **[Ana Lopez](https://x/u)** acknowledged it."
        );
        assert_eq!(
            run_paged_again_markdown(&RunPagedAgainFeedTextInput {
                policy_link,
                page_again_number: 5,
                minutes: 90,
                record_kind: "alert".to_string(),
                acknowledged_by: None,
            }),
            "On-call policy **[Payments](https://x/p)** is paging again (5 of 5, the last time): the alert is still not resolved 1 hour 30 minutes after it was acknowledged."
        );
    }
}
