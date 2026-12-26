//! The feed entries of an on-call run's steps (Node's `Utils/OnCall/OnCallFeedText.ts`): each
//! page it sends - or does not send - and each of its people's answers, one sentence each, in
//! the words the run's Slack and Microsoft Teams message uses, written to the feed of the
//! record the run is for.
//!
//! ```text
//! On-call policy PolicyX is paging Nitin Kumar via push notification and email at First line
//!   (Level 1 of 3, schedule Primary).
//! On-call policy PolicyX could not page Nitin Kumar via email at Level 1 of 3.
//! On-call policy PolicyX is paging Nitin Kumar again via phone call at Level 1 of 3.
//! Nitin Kumar did not answer the phone call from on-call policy PolicyX at Level 1 of 3.
//! Nitin Kumar acknowledged the page from on-call policy PolicyX at Level 1 of 3 via phone call.
//! On-call policy PolicyX paged nobody at Level 2 of 3: this escalation rule has no responders,
//!   so the next level was paged at once.
//! ```
//!
//! A page's entry, and one sent later, are written as their notifications are handed to their
//! senders, so they say the page is under way - "is paging" - never that it reached the person
//! (#13776). A notification that could not be sent never says why in the feed: a provider's
//! reasons can hold the person's phone number or address. A direct page - people, a team or a
//! schedule paged with no policy behind it - reads the same way, with whoever started it where
//! the policy is, and no escalation rule.

use super::channels::{
    sort_channels, CallOutcomeLine, OnCallPageChannel, OnCallPageNotificationEvent,
    OnCallPageNotificationNews,
};
use crate::escalation::{
    LEVEL_HAS_NO_RESPONDERS_MESSAGE, LEVEL_NOT_DELIVERED_MESSAGE, LEVEL_PAGED_NOBODY_MESSAGE,
    LEVEL_SKIPPED_BY_ESCALATION_MESSAGE, ON_CALL_PAGE_SENT_STATUS_MESSAGE,
    PASSED_ON_STATUS_MESSAGE,
};
use chrono::{DateTime, TimeZone, Utc};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::js;
use ou_notifications::installation_brand;

/// A step's status (`OnCallDutyExecutionLogTimelineStatus`): its page was sent.
pub const STEP_NOTIFICATION_SENT: &str = "Notification Sent";
/// The person acknowledged it.
pub const STEP_ACKNOWLEDGED: &str = "Successfully Acknowledged";
/// The person escalated it.
pub const STEP_PASSED_ON: &str = "Passed On";
/// Its page could not go out.
pub const STEP_ERROR: &str = "Error";
/// It paged nobody.
pub const STEP_SKIPPED: &str = "Skipped";
/// Another policy's run is paging the person about the record already.
pub const STEP_ALREADY_PAGED: &str = "Already Paged";

/// A level's line written before levels were passed at once
/// (`LEGACY_ON_CALL_LEVEL_NO_USERS_TIMELINE_MESSAGE`).
const LEGACY_LEVEL_NO_USERS_MESSAGE: &str = "Skipped because no users in this rule.";

/// The status message pages escalated before the rename were given
/// (`LEGACY_ON_CALL_PAGE_PASSED_ON_STATUS_MESSAGE`).
const LEGACY_PASSED_ON_STATUS_MESSAGE: &str = "Passed on: could not take this page.";

/// The line for somebody a later rule would have paged, who had escalated the run's page
/// already (`ON_CALL_PAGE_PASSED_ON_SKIP_TIMELINE_MESSAGE`).
pub const PASSED_ON_SKIP_MESSAGE: &str = "Skipped because they escalated this page.";

/// The same line as runs before the rename wrote it
/// (`LEGACY_ON_CALL_PAGE_PASSED_ON_SKIP_TIMELINE_MESSAGE`).
const LEGACY_PASSED_ON_SKIP_MESSAGE: &str = "Skipped because they passed this page on.";

/// The second line of a level, or a direct page, for somebody it pages already
/// (`ALREADY_PAGED_TIMELINE_MESSAGE`).
pub const ALREADY_PAGED_TIMELINE_MESSAGE: &str =
    "Skipped because notification sent to this user already.";

/// What a step names when its rule has no name (`UNNAMED_RULE`).
const UNNAMED_RULE: &str = "Unnamed Rule";

/// The start of the line of somebody away with nobody to cover (`AWAY_TIMELINE_MESSAGE_PREFIX`).
const AWAY_MESSAGE_PREFIX: &str = "Skipped because this user is away until ";

/// The parts of a merged page's line (`OnCallPageMerge`).
const MERGED_MESSAGE_START: &str = "Already paged about this by ";
const MERGED_MESSAGE_END: &str = ", so not paged again.";
const MERGED_DIRECTLY_MESSAGE_START: &str = "Already paged directly about this by ";
const MERGED_BY_WORKFLOW_MESSAGE_START: &str = "Already paged about this through the workflow ";
/// What a merged page's line names when it names no policy (`ON_CALL_PAGE_MERGE_UNNAMED_POLICY`).
const MERGED_UNNAMED_POLICY: &str = "another on-call policy";
/// What a merged page's line that cannot be read names (`ON_CALL_PAGE_MERGE_UNKNOWN_PAGE`).
const MERGED_UNKNOWN_PAGE: &str = "another page";

/// A step of a policy's run, as its feed entries are written from (`OnCallStepFeedTextInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StepFeedTextInput {
    /// The step's status.
    pub status: String,
    /// The policy, as a link to it in the Dashboard.
    pub policy_link: MarkdownText,
    /// The escalation rule that ran, as typed.
    pub rule_name: Option<String>,
    /// Its place in the policy: unknown, the rule is named by its name alone.
    pub rule_order: Option<i64>,
    /// How many levels the policy has.
    pub rule_count: Option<i64>,
    /// The schedule the person was on call in, as typed.
    pub schedule_name: Option<String>,
    /// The person was paged as the next in that schedule's rotation.
    pub is_next_in_rotation: bool,
    /// The team the person was paged as a member of, as typed.
    pub team_name: Option<String>,
    /// Who was paged, as a link to them; none when nobody was.
    pub recipient: Option<MarkdownText>,
    /// Who the page was meant for, when a user override sent it to someone else.
    pub overridden_user: Option<MarkdownText>,
    /// What the step itself says.
    pub status_message: Option<String>,
    /// An observer's page: answered, the person has seen it.
    pub is_observer_page: bool,
    /// How the page reached the person, or how they answered it.
    pub channels: Vec<OnCallPageChannel>,
}

/// Who started a direct page (`OnCallDirectPagePager`): the workflow whose step started it, or
/// the person who did; with neither, the product itself is named.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPagePager {
    /// The workflow, by the name it had then.
    pub workflow_name: Option<String>,
    /// The person, as a link to them.
    pub started_by_user: Option<MarkdownText>,
}

/// A step of a direct page (`OnCallDirectPageStepFeedTextInput`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DirectPageStepFeedTextInput {
    /// The step's status.
    pub status: String,
    /// Who started the page.
    pub pager: DirectPagePager,
    /// The schedule the person was on call in, as typed.
    pub schedule_name: Option<String>,
    /// The team the person was paged as a member of, as typed.
    pub team_name: Option<String>,
    /// Who was paged, as a link to them; none when nobody was.
    pub recipient: Option<MarkdownText>,
    /// Who the page was meant for, when a user override sent it to someone else.
    pub overridden_user: Option<MarkdownText>,
    /// What the step itself says.
    pub status_message: Option<String>,
    /// An observer's page.
    pub is_observer_page: bool,
    /// How the page reached the person, or how they answered it.
    pub channels: Vec<OnCallPageChannel>,
}

/// `mdText`: `literals` around `values`, each value escaped for where it stands.
pub(super) fn md(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
    FeedMarkdown::template(literals, values)
}

/// Markdown written as it is.
pub(super) fn m(text: &MarkdownText) -> MarkdownArg<'_> {
    MarkdownArg::Markdown(text)
}

/// Text, escaped where it stands.
pub(super) fn t(text: &str) -> MarkdownArg<'_> {
    MarkdownArg::Text(text)
}

/// `FeedMarkdown.join`.
pub(super) fn join(items: &[MarkdownText], separator: &str) -> MarkdownText {
    let args: Vec<MarkdownArg<'_>> = items.iter().map(MarkdownArg::Markdown).collect();
    FeedMarkdown::join(&args, separator)
}

/// Whether `value` says anything (`hasMarkdown`).
pub(super) fn has_markdown(value: Option<&MarkdownText>) -> bool {
    value.is_some_and(|value| !js::trim(value.as_str()).is_empty())
}

/// `(value || "").trim()`.
pub(super) fn trimmed(value: Option<&String>) -> &str {
    js::trim(value.map_or("", String::as_str))
}

/// "On-call policy **PolicyX**", or "on-call policy ..." inside a sentence (`getPolicy`).
pub(super) fn policy(link: &MarkdownText, in_sentence: bool) -> MarkdownText {
    if in_sentence {
        md(&["on-call policy **", "**"], &[m(link)])
    } else {
        md(&["On-call policy **", "**"], &[m(link)])
    }
}

/// The rule's name, or "Unnamed Rule" (`getRuleName`).
fn rule_name(name: Option<&String>) -> String {
    let name = trimmed(name);
    if name.is_empty() {
        UNNAMED_RULE.to_string()
    } else {
        name.to_string()
    }
}

/// Channels as a sentence lists them: "SMS", "SMS and email", "phone call, SMS and email"
/// (`getChannelList`).
fn channel_list(channels: &[OnCallPageChannel]) -> MarkdownText {
    let names: Vec<MarkdownText> = sort_channels(channels)
        .into_iter()
        .map(|channel| md(&["", ""], &[t(channel.name())]))
        .collect();
    match names.split_last() {
        None => MarkdownText::default(),
        Some((last, [])) => last.clone(),
        Some((last, rest)) => {
            let rest = join(rest, ", ");
            md(&["", " and ", ""], &[m(&rest), m(last)])
        }
    }
}

/// " via SMS and email", or nothing when no channel is known (`getVia`).
fn via(channels: &[OnCallPageChannel]) -> MarkdownText {
    if sort_channels(channels).is_empty() {
        return MarkdownText::default();
    }
    let list = channel_list(channels);
    md(&[" via ", ""], &[m(&list)])
}

/// The name of a level the person escalating would see (`getOnCallPassOnLevelName`): its own,
/// none when it has none or only its default ("Level 2").
pub fn level_name(name: Option<&String>, order: i64) -> Option<String> {
    let name = trimmed(name);
    if name.is_empty() || is_default_rule_name(name, order) {
        return None;
    }
    Some(name.to_string())
}

/// Whether `name` is the default name of the rule at `order` (`isDefaultEscalationRuleName`).
fn is_default_rule_name(name: &str, order: i64) -> bool {
    let normalize = |text: &str| {
        js::trim(text)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    normalize(name) == normalize(&format!("Level {}", order.max(1)))
}

/// How many levels to say there are: the policy's count, never fewer than the level's own
/// place (`getOnCallPassOnLevelCount`).
pub fn level_count(order: i64, count: Option<i64>) -> i64 {
    count.unwrap_or(0).max(order)
}

/// A level, as the Escalate dialog names it: what is said in bold, and the place to say in
/// brackets after a name (`LevelParts`).
struct LevelParts {
    lead: MarkdownText,
    place: Option<String>,
}

/// `getLevelParts`.
fn level_parts(input: &StepFeedTextInput) -> LevelParts {
    let order = match input.rule_order {
        Some(order) if order >= 1 => order,
        _ => {
            let name = rule_name(input.rule_name.as_ref());
            return LevelParts {
                lead: md(&["escalation rule **", "**"], &[t(&name)]),
                place: None,
            };
        }
    };
    let place = match input.rule_count {
        Some(count) if count > 0 => {
            format!("Level {order} of {}", level_count(order, Some(count)))
        }
        _ => format!("Level {order}"),
    };
    match level_name(input.rule_name.as_ref(), order) {
        Some(name) => LevelParts {
            lead: md(&["**", "**"], &[t(&name)]),
            place: Some(place),
        },
        None => LevelParts {
            lead: md(&["**", "**"], &[t(&place)]),
            place: None,
        },
    }
}

/// "**First line** (Level 1 of 3)", or "**Level 1 of 3**" (`getLevel`).
fn level(input: &StepFeedTextInput) -> MarkdownText {
    let parts = level_parts(input);
    match parts.place {
        Some(place) => md(&["", " (", ")"], &[m(&parts.lead), t(&place)]),
        None => parts.lead,
    }
}

/// Where the rule sits, with the schedule in the same brackets as the level's place, then the
/// team (`getRuleClause`).
fn rule_clause(input: &StepFeedTextInput) -> MarkdownText {
    let schedule_name = trimmed(input.schedule_name.as_ref());
    let team_name = trimmed(input.team_name.as_ref());
    let parts = level_parts(input);
    let mut in_brackets: Vec<MarkdownText> = Vec::new();
    if let Some(place) = &parts.place {
        in_brackets.push(md(&["", ""], &[t(place)]));
    }
    if !schedule_name.is_empty() {
        in_brackets.push(if input.is_next_in_rotation {
            md(&["next in the **", "** rotation"], &[t(schedule_name)])
        } else {
            md(&["schedule **", "**"], &[t(schedule_name)])
        });
    }
    let brackets = if in_brackets.is_empty() {
        MarkdownText::default()
    } else {
        let inside = join(&in_brackets, ", ");
        md(&[" (", ")"], &[m(&inside)])
    };
    let team = if team_name.is_empty() {
        MarkdownText::default()
    } else {
        md(&[", as a member of **", "**"], &[t(team_name)])
    };
    md(&["", "", "", ""], &[m(&parts.lead), m(&brackets), m(&team)])
}

/// A message as a sentence of its own, ending once (`asSentence`).
pub(super) fn as_sentence(message: &str) -> MarkdownText {
    if message.ends_with(['.', '!', '?']) {
        md(&["", ""], &[t(message)])
    } else {
        md(&["", "."], &[t(message)])
    }
}

/// When somebody away with nobody to cover returns, as their line says it
/// (`readAwayUntil`): "Skipped because this user is away until 2026-10-17 09:00 UTC, ...".
pub fn read_away_until(status_message: Option<&str>) -> Option<DateTime<Utc>> {
    let rest = status_message?.strip_prefix(AWAY_MESSAGE_PREFIX)?;
    let bytes = rest.as_bytes();
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let part = rest.get(range)?;
        if part.bytes().all(|b| b.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let shape_holds = bytes.len() >= 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b' '
        && bytes[13] == b':'
        && rest.get(16..20) == Some(" UTC")
        && matches!(bytes.get(20), None | Some(b',' | b'.'));
    if !shape_holds {
        return None;
    }
    let year = i32::try_from(digits(0..4)?).ok()?;
    Utc.with_ymd_and_hms(
        year,
        digits(5..7)?,
        digits(8..10)?,
        digits(11..13)?,
        digits(14..16)?,
        0,
    )
    .single()
}

/// What a step said about itself, as its own sentence, or nothing (`getStepMessageSentence`).
fn step_message_sentence(status_message: Option<&String>) -> MarkdownText {
    let message = trimmed(status_message);
    if message.is_empty()
        || is_passed_on_status_message(Some(message))
        || message.to_lowercase() == ON_CALL_PAGE_SENT_STATUS_MESSAGE.to_lowercase()
    {
        return MarkdownText::default();
    }
    if let Some(until) = read_away_until(Some(message)) {
        let code = FeedMarkdown::code(&until.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string());
        return md(
            &["Away until ", ", and nobody is named to cover for them."],
            &[m(&code)],
        );
    }
    as_sentence(message)
}

/// Whether a step's headline is all there is to say of its answer (`isAnswerSaidInHeadline`).
fn is_answer_said_in_headline(status: &str) -> bool {
    status == STEP_ACKNOWLEDGED || status == STEP_ALREADY_PAGED
}

/// Where a level that paged nobody moved the run on to, at once (`getMovedOnClause`).
fn moved_on_clause(input: &StepFeedTextInput) -> MarkdownText {
    match (input.rule_order, input.rule_count) {
        (Some(order), Some(count)) if order >= 1 && count >= 1 => {
            if order < count {
                md(&[", so the next level was paged at once"], &[])
            } else {
                MarkdownText::default()
            }
        }
        _ => md(&[", so the policy moved on at once"], &[]),
    }
}

/// Which of the lines of a level that paged nobody a line is (`OnCallEmptyLevelLine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmptyLevelLine {
    /// The level names nobody; the run moved on at once.
    NoResponders,
    /// The level named somebody and paged nobody; the run moved on at once.
    PagedNobody,
    /// Written before levels were passed at once.
    Legacy,
}

/// `readOnCallEmptyLevelLine`.
pub fn read_empty_level_line(status_message: Option<&str>) -> Option<EmptyLevelLine> {
    match js::trim(status_message.unwrap_or_default()) {
        LEVEL_HAS_NO_RESPONDERS_MESSAGE => Some(EmptyLevelLine::NoResponders),
        LEVEL_PAGED_NOBODY_MESSAGE => Some(EmptyLevelLine::PagedNobody),
        LEGACY_LEVEL_NO_USERS_MESSAGE => Some(EmptyLevelLine::Legacy),
        _ => None,
    }
}

/// Whether a line is the one a level skipped by escalating gets
/// (`isOnCallLevelSkippedByEscalationMessage`).
pub fn is_level_skipped_by_escalation(status_message: Option<&str>) -> bool {
    js::trim(status_message.unwrap_or_default()) == LEVEL_SKIPPED_BY_ESCALATION_MESSAGE
}

/// Whether a line is the one a level whose pages were not delivered gets
/// (`isOnCallLevelNotDeliveredMessage`).
pub fn is_level_not_delivered(status_message: Option<&str>) -> bool {
    js::trim(status_message.unwrap_or_default()) == LEVEL_NOT_DELIVERED_MESSAGE
}

/// Whether a status message is the one an escalated page is given, in today's words or
/// before the rename (`isOnCallPagePassedOnStatusMessage`).
pub fn is_passed_on_status_message(status_message: Option<&str>) -> bool {
    let message = js::trim(status_message.unwrap_or_default());
    message == PASSED_ON_STATUS_MESSAGE || message == LEGACY_PASSED_ON_STATUS_MESSAGE
}

/// Whether a line is the one that passes over somebody who escalated
/// (`isOnCallPagePassedOnSkipTimelineMessage`).
pub fn is_passed_on_skip_line(status_message: Option<&str>) -> bool {
    let message = js::trim(status_message.unwrap_or_default());
    message == PASSED_ON_SKIP_MESSAGE || message == LEGACY_PASSED_ON_SKIP_MESSAGE
}

/// Whether a step about nobody says all there is in its headline (`isSaidInItsOwnWords`).
fn is_said_in_its_own_words(input: &StepFeedTextInput) -> bool {
    if has_markdown(input.recipient.as_ref()) {
        return false;
    }
    let message = input.status_message.as_deref();
    if read_empty_level_line(message).is_some()
        || is_level_skipped_by_escalation(message)
        || is_level_not_delivered(message)
    {
        return true;
    }
    !trimmed(input.team_name.as_ref()).is_empty()
        && trimmed(input.schedule_name.as_ref()).is_empty()
}

/// What kind of page a merged page's line names (`OnCallPageCoverKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverKind {
    /// Another policy's run.
    Policy,
    /// A page a person sent from Slack or Microsoft Teams.
    PersonPage,
    /// A workflow's page.
    WorkflowPage,
}

/// The name between `start` and `end` of a line (`readPolicyNameBetween`).
fn name_between(message: Option<&str>, start: &str, end: &str) -> Option<String> {
    let line = js::trim(message.unwrap_or_default());
    if !line.starts_with(start) || !line.ends_with(end) || line.len() <= start.len() + end.len() {
        return None;
    }
    let name = &line[start.len()..line.len() - end.len()];
    (!js::trim(name).is_empty()).then(|| name.to_string())
}

/// What a merged page's line names, of any kind (`readOnCallPageMergedLine`): a policy - with
/// no name for one that names none - a person, or a workflow. None for any other line.
pub fn read_merged_line(message: Option<&str>) -> Option<(CoverKind, Option<String>)> {
    if let Some(name) = name_between(
        message,
        MERGED_BY_WORKFLOW_MESSAGE_START,
        MERGED_MESSAGE_END,
    ) {
        return Some((CoverKind::WorkflowPage, Some(name)));
    }
    if let Some(name) = name_between(message, MERGED_DIRECTLY_MESSAGE_START, MERGED_MESSAGE_END) {
        return Some((CoverKind::PersonPage, Some(name)));
    }
    let policy = name_between(message, MERGED_MESSAGE_START, MERGED_MESSAGE_END)?;
    Some((
        CoverKind::Policy,
        (policy != MERGED_UNNAMED_POLICY).then_some(policy),
    ))
}

/// What a merged page's line says is paging them already (`getAlreadyPagedBy`).
fn already_paged_by(status_message: Option<&String>) -> MarkdownText {
    match read_merged_line(status_message.map(String::as_str)) {
        None => md(&["", ""], &[t(MERGED_UNKNOWN_PAGE)]),
        Some((CoverKind::PersonPage, Some(name))) => md(&["**", "**"], &[t(&name)]),
        Some((CoverKind::WorkflowPage, Some(name))) => md(&["workflow **", "**"], &[t(&name)]),
        Some((_, Some(name))) => md(&["on-call policy **", "**"], &[t(&name)]),
        Some((_, None)) => md(&["", ""], &[t(MERGED_UNNAMED_POLICY)]),
    }
}

/// Who was (or was not) paged, by which policy, at which rule (`getStepHeadline`).
fn step_headline(input: &StepFeedTextInput) -> MarkdownText {
    let policy_text = policy(&input.policy_link, false);
    let message = input.status_message.as_deref();
    let Some(recipient) = input.recipient.as_ref().filter(|r| has_markdown(Some(r))) else {
        let level_text = level(input);
        if is_level_skipped_by_escalation(message) {
            return md(
                &["", " skipped ", ": the page was escalated past it."],
                &[m(&policy_text), m(&level_text)],
            );
        }
        if is_level_not_delivered(message) {
            let moved_on = moved_on_clause(input);
            return md(
                &["", " reached nobody at ", ": no page was delivered", "."],
                &[m(&policy_text), m(&level_text), m(&moved_on)],
            );
        }
        let empty_level = read_empty_level_line(message);
        if matches!(
            empty_level,
            Some(EmptyLevelLine::NoResponders | EmptyLevelLine::PagedNobody)
        ) {
            let why = if empty_level == Some(EmptyLevelLine::NoResponders) {
                md(&[": this escalation rule has no responders"], &[])
            } else {
                MarkdownText::default()
            };
            let moved_on = moved_on_clause(input);
            return md(
                &["", " paged nobody at ", "", "", "."],
                &[m(&policy_text), m(&level_text), m(&why), m(&moved_on)],
            );
        }
        let schedule_name = trimmed(input.schedule_name.as_ref());
        let team_name = trimmed(input.team_name.as_ref());
        let reason = if !schedule_name.is_empty() {
            if input.is_next_in_rotation {
                md(
                    &["nobody was next in the **", "** rotation"],
                    &[t(schedule_name)],
                )
            } else {
                md(
                    &["nobody was on call in schedule **", "**"],
                    &[t(schedule_name)],
                )
            }
        } else if !team_name.is_empty() {
            md(&["team **", "** has no members"], &[t(team_name)])
        } else {
            md(&["this escalation rule has no responders"], &[])
        };
        return md(
            &["", " paged nobody at ", ": ", "."],
            &[m(&policy_text), m(&level_text), m(&reason)],
        );
    };
    let recipient = md(&["**", "**"], &[m(recipient)]);
    let rule = rule_clause(input);
    let via_text = via(&input.channels);
    let answered_via =
        if has_markdown(Some(&via_text)) && !trimmed(input.team_name.as_ref()).is_empty() {
            md(&[",", ""], &[m(&via_text)])
        } else {
            via_text.clone()
        };
    let in_sentence = policy(&input.policy_link, true);
    match input.status.as_str() {
        STEP_ACKNOWLEDGED if input.is_observer_page => md(
            &[
                "",
                " has seen the page from ",
                " at ",
                "",
                ", as an observer.",
            ],
            &[m(&recipient), m(&in_sentence), m(&rule), m(&answered_via)],
        ),
        STEP_ACKNOWLEDGED => md(
            &["", " acknowledged the page from ", " at ", "", "."],
            &[m(&recipient), m(&in_sentence), m(&rule), m(&answered_via)],
        ),
        STEP_PASSED_ON => md(
            &["", " escalated the page from ", " at ", "", "."],
            &[m(&recipient), m(&in_sentence), m(&rule), m(&answered_via)],
        ),
        STEP_ERROR => md(
            &["", " could not page ", " at ", "."],
            &[m(&policy_text), m(&recipient), m(&rule)],
        ),
        STEP_SKIPPED => md(
            &["", " did not page ", " at ", "."],
            &[m(&policy_text), m(&recipient), m(&rule)],
        ),
        STEP_NOTIFICATION_SENT => md(
            &["", " is paging ", "", " at ", "."],
            &[m(&policy_text), m(&recipient), m(&via_text), m(&rule)],
        ),
        STEP_ALREADY_PAGED => {
            let by = already_paged_by(input.status_message.as_ref());
            md(
                &[
                    "",
                    " did not page ",
                    " again at ",
                    ": ",
                    " is paging them about this already.",
                ],
                &[m(&policy_text), m(&recipient), m(&rule), m(&by)],
            )
        }
        _ => md(
            &["", " is paging ", " at ", "."],
            &[m(&policy_text), m(&recipient), m(&rule)],
        ),
    }
}

/// Who started a direct page, where a policy's run names the policy: "Workflow **Page SRE**",
/// the person, or the product (`getDirectPagePager`).
pub(super) fn direct_page_pager(pager: &DirectPagePager, in_sentence: bool) -> MarkdownText {
    let workflow_name = trimmed(pager.workflow_name.as_ref());
    if !workflow_name.is_empty() {
        return if in_sentence {
            md(&["workflow **", "**"], &[t(workflow_name)])
        } else {
            md(&["Workflow **", "**"], &[t(workflow_name)])
        };
    }
    if let Some(user) = pager
        .started_by_user
        .as_ref()
        .filter(|u| has_markdown(Some(u)))
    {
        return md(&["**", "**"], &[m(user)]);
    }
    md(&["", ""], &[t(installation_brand().name())])
}

/// Why the person was among those paged: ", on call in schedule **Primary**" or ", as a member
/// of **Platform**" (`getDirectPageVia`).
fn direct_page_via(input: &DirectPageStepFeedTextInput) -> MarkdownText {
    let schedule_name = trimmed(input.schedule_name.as_ref());
    let team_name = trimmed(input.team_name.as_ref());
    if !schedule_name.is_empty() {
        return md(&[", on call in schedule **", "**"], &[t(schedule_name)]);
    }
    if !team_name.is_empty() {
        return md(&[", as a member of **", "**"], &[t(team_name)]);
    }
    MarkdownText::default()
}

/// Who a direct page paged, or did not, and through what (`getDirectPageStepHeadline`).
fn direct_page_step_headline(input: &DirectPageStepFeedTextInput) -> MarkdownText {
    let pager = direct_page_pager(&input.pager, false);
    let Some(recipient) = input.recipient.as_ref().filter(|r| has_markdown(Some(r))) else {
        let schedule_name = trimmed(input.schedule_name.as_ref());
        let team_name = trimmed(input.team_name.as_ref());
        if !schedule_name.is_empty() {
            return md(
                &[
                    "",
                    " paged nobody: nobody was on call in schedule **",
                    "**.",
                ],
                &[m(&pager), t(schedule_name)],
            );
        }
        if !team_name.is_empty() {
            return md(
                &["", " paged nobody: team **", "** has no members."],
                &[m(&pager), t(team_name)],
            );
        }
        return md(&["", " paged nobody."], &[m(&pager)]);
    };
    let recipient = md(&["**", "**"], &[m(recipient)]);
    let via_text = direct_page_via(input);
    let channels = via(&input.channels);
    let in_sentence = direct_page_pager(&input.pager, true);
    match input.status.as_str() {
        STEP_ACKNOWLEDGED if input.is_observer_page => md(
            &["", " has seen the page from ", "", ", as an observer."],
            &[m(&recipient), m(&in_sentence), m(&channels)],
        ),
        STEP_ACKNOWLEDGED => md(
            &["", " acknowledged the page from ", "", "."],
            &[m(&recipient), m(&in_sentence), m(&channels)],
        ),
        STEP_PASSED_ON => md(
            &["", " escalated the page from ", "", "."],
            &[m(&recipient), m(&in_sentence), m(&channels)],
        ),
        STEP_ERROR => md(
            &["", " could not page ", "", "."],
            &[m(&pager), m(&recipient), m(&via_text)],
        ),
        STEP_SKIPPED => md(
            &["", " did not page ", "", "."],
            &[m(&pager), m(&recipient), m(&via_text)],
        ),
        STEP_NOTIFICATION_SENT => md(
            &["", " is paging ", "", "", "."],
            &[m(&pager), m(&recipient), m(&channels), m(&via_text)],
        ),
        STEP_ALREADY_PAGED => {
            let by = already_paged_by(input.status_message.as_ref());
            md(
                &[
                    "",
                    " did not page ",
                    " again",
                    ": ",
                    " is paging them about this already.",
                ],
                &[m(&pager), m(&recipient), m(&via_text), m(&by)],
            )
        }
        _ => md(
            &["", " is paging ", "", "."],
            &[m(&pager), m(&recipient), m(&via_text)],
        ),
    }
}

/// The sentences after a headline about somebody: who they cover for, and what the step said
/// of itself.
fn after_headline(
    sentences: &mut Vec<MarkdownText>,
    status: &str,
    overridden_user: Option<&MarkdownText>,
    status_message: Option<&String>,
) {
    if let Some(overridden) = overridden_user.filter(|u| has_markdown(Some(u))) {
        sentences.push(md(
            &["They are covering for ", " (a user override)."],
            &[m(overridden)],
        ));
    }
    let message = if is_answer_said_in_headline(status) {
        MarkdownText::default()
    } else {
        step_message_sentence(status_message)
    };
    if has_markdown(Some(&message)) {
        sentences.push(message);
    }
}

/// One step of a run: a page sent, acknowledged, skipped or failed
/// (`OnCallFeedText.getStepMarkdown`).
pub fn step_markdown(input: &StepFeedTextInput) -> String {
    let mut sentences = vec![step_headline(input)];
    if !is_said_in_its_own_words(input) {
        let overridden = input
            .overridden_user
            .as_ref()
            .filter(|_| has_markdown(input.recipient.as_ref()));
        after_headline(
            &mut sentences,
            &input.status,
            overridden,
            input.status_message.as_ref(),
        );
    }
    join(&sentences, "\n\n").into_string()
}

/// One step of a direct page (`OnCallFeedText.getDirectPageStepMarkdown`).
pub fn direct_page_step_markdown(input: &DirectPageStepFeedTextInput) -> String {
    let mut sentences = vec![direct_page_step_headline(input)];
    if has_markdown(input.recipient.as_ref()) {
        after_headline(
            &mut sentences,
            &input.status,
            input.overridden_user.as_ref(),
            input.status_message.as_ref(),
        );
    }
    join(&sentences, "\n\n").into_string()
}

/// How a call a machine answered ended, as the feed says it after "did not answer the phone
/// call" (`getCallMachineAnsweredFeedSentence`).
pub fn machine_answered_feed_sentence(outcome: Option<CallOutcomeLine>) -> Option<&'static str> {
    match outcome? {
        CallOutcomeLine::VoicemailMessageLeft => {
            Some("It went to voicemail, and a message was left.")
        }
        CallOutcomeLine::VoicemailNoMessage => {
            Some("It went to voicemail, and no message was left.")
        }
        CallOutcomeLine::Voicemail => Some("It went to voicemail."),
        CallOutcomeLine::Fax => Some("A fax machine picked up."),
        _ => None,
    }
}

/// Whether a call's outcome is one a machine answered (`isMachineAnsweredCallOutcome`).
pub fn is_machine_answered(outcome: Option<CallOutcomeLine>) -> bool {
    machine_answered_feed_sentence(outcome).is_some()
}

/// How a call ended, as its line says (`readCallOutcomeMessage`): "Call ID: CA1. The call was
/// not answered: it rang out.", or the sentence alone.
pub fn read_call_outcome(status_message: Option<&str>) -> Option<CallOutcomeLine> {
    let message = js::trim(status_message.unwrap_or_default());
    let sentence = message
        .strip_prefix("Call ID: ")
        .and_then(|rest| {
            let (id, sentence) = rest.split_once(". ")?;
            (!id.is_empty() && !id.chars().any(char::is_whitespace)).then_some(sentence)
        })
        .unwrap_or(message);
    let known = [
        ("The call was answered.", CallOutcomeLine::Answered),
        (
            "The call was not answered: it rang out.",
            CallOutcomeLine::RangOut,
        ),
        (
            "The call was not answered: the line was busy, or the call was declined.",
            CallOutcomeLine::Busy,
        ),
        (
            "The call could not be connected.",
            CallOutcomeLine::NotConnected,
        ),
        (
            "The call was not answered: it went to voicemail, and a message was left.",
            CallOutcomeLine::VoicemailMessageLeft,
        ),
        (
            "The call was not answered: it went to voicemail, and no message was left.",
            CallOutcomeLine::VoicemailNoMessage,
        ),
        (
            "The call was not answered: it went to voicemail.",
            CallOutcomeLine::Voicemail,
        ),
        (
            "The call was not answered: a fax machine picked up.",
            CallOutcomeLine::Fax,
        ),
    ];
    if let Some((_, outcome)) = known.iter().find(|(words, _)| *words == sentence) {
        return Some(*outcome);
    }
    let seconds = sentence
        .strip_prefix("The call was answered and lasted ")?
        .strip_suffix(" seconds.")
        .or_else(|| {
            sentence
                .strip_prefix("The call was answered and lasted ")?
                .strip_suffix(" second.")
        })?;
    let lasted: u64 = seconds.parse().ok()?;
    let expected = if lasted == 1 {
        "The call was answered and lasted 1 second.".to_string()
    } else {
        format!("The call was answered and lasted {lasted} seconds.")
    };
    (expected == sentence).then_some(CallOutcomeLine::Answered)
}

/// What follows "did not answer the phone call ..." of a call a machine answered
/// (`getMachineAnsweredClause`).
fn machine_answered_clause(news: &OnCallPageNotificationNews) -> MarkdownText {
    match machine_answered_feed_sentence(news.call_outcome) {
        Some(sentence) => md(&[" ", ""], &[t(sentence)]),
        None => MarkdownText::default(),
    }
}

/// A notification of a person's page told of after the page's own entry: one their On-Call
/// Rules sent later, one that could not be sent, or a call they did not pick up
/// (`OnCallFeedText.getStepNotificationMarkdown`). Empty without a person or a channel.
pub fn step_notification_markdown(
    input: &StepFeedTextInput,
    news: &OnCallPageNotificationNews,
) -> String {
    let Some(recipient) = input.recipient.as_ref().filter(|r| has_markdown(Some(r))) else {
        return String::new();
    };
    let via_text = via(&news.channels);
    if !has_markdown(Some(&via_text)) {
        return String::new();
    }
    let policy_text = policy(&input.policy_link, false);
    let recipient = md(&["**", "**"], &[m(recipient)]);
    let rule = rule_clause(input);
    let sentence = match news.event {
        OnCallPageNotificationEvent::Failed => md(
            &["", " could not page ", "", " at ", "."],
            &[m(&policy_text), m(&recipient), m(&via_text), m(&rule)],
        ),
        OnCallPageNotificationEvent::NotAnswered => {
            let list = channel_list(&news.channels);
            let in_sentence = policy(&input.policy_link, true);
            let machine = machine_answered_clause(news);
            md(
                &["", " did not answer the ", " from ", " at ", ".", ""],
                &[
                    m(&recipient),
                    m(&list),
                    m(&in_sentence),
                    m(&rule),
                    m(&machine),
                ],
            )
        }
        OnCallPageNotificationEvent::SentLater => {
            let again = if news.is_paged_before {
                md(&[" again"], &[])
            } else {
                MarkdownText::default()
            };
            md(
                &["", " is paging ", "", "", " at ", "."],
                &[
                    m(&policy_text),
                    m(&recipient),
                    m(&again),
                    m(&via_text),
                    m(&rule),
                ],
            )
        }
    };
    sentence.into_string()
}

/// The same for a direct page (`OnCallFeedText.getDirectPageStepNotificationMarkdown`).
pub fn direct_page_step_notification_markdown(
    input: &DirectPageStepFeedTextInput,
    news: &OnCallPageNotificationNews,
) -> String {
    let Some(recipient) = input.recipient.as_ref().filter(|r| has_markdown(Some(r))) else {
        return String::new();
    };
    let channels = via(&news.channels);
    if !has_markdown(Some(&channels)) {
        return String::new();
    }
    let pager = direct_page_pager(&input.pager, false);
    let recipient = md(&["**", "**"], &[m(recipient)]);
    let via_text = direct_page_via(input);
    let sentence = match news.event {
        OnCallPageNotificationEvent::Failed => md(
            &["", " could not page ", "", "", "."],
            &[m(&pager), m(&recipient), m(&channels), m(&via_text)],
        ),
        OnCallPageNotificationEvent::NotAnswered => {
            let list = channel_list(&news.channels);
            let in_sentence = direct_page_pager(&input.pager, true);
            let machine = machine_answered_clause(news);
            md(
                &["", " did not answer the ", " from ", ".", ""],
                &[m(&recipient), m(&list), m(&in_sentence), m(&machine)],
            )
        }
        OnCallPageNotificationEvent::SentLater => {
            let again = if news.is_paged_before {
                md(&[" again"], &[])
            } else {
                MarkdownText::default()
            };
            md(
                &["", " is paging ", "", "", "", "."],
                &[
                    m(&pager),
                    m(&recipient),
                    m(&again),
                    m(&channels),
                    m(&via_text),
                ],
            )
        }
    };
    sentence.into_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn link(text: &str) -> MarkdownText {
        FeedMarkdown::link(MarkdownArg::Text(text), "https://oneuptime.example.com/x")
    }

    fn step(status: &str) -> StepFeedTextInput {
        StepFeedTextInput {
            status: status.to_string(),
            policy_link: link("Payments"),
            rule_name: Some("Level 1".to_string()),
            rule_order: Some(1),
            rule_count: Some(3),
            recipient: Some(link("Nitin Kumar")),
            ..StepFeedTextInput::default()
        }
    }

    const P: &str = "[Payments](https://oneuptime.example.com/x)";
    const N: &str = "[Nitin Kumar](https://oneuptime.example.com/x)";

    #[test]
    fn a_page_sent_is_under_way_via_its_channels_at_its_level() {
        let mut input = step(STEP_NOTIFICATION_SENT);
        input.channels = vec![OnCallPageChannel::Email, OnCallPageChannel::Push];
        input.status_message = Some(ON_CALL_PAGE_SENT_STATUS_MESSAGE.to_string());
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** is paging **{N}** via push notification and email at **Level 1 of 3**.")
        );
    }

    #[test]
    fn a_named_level_says_its_place_and_schedule_in_one_pair_of_brackets() {
        let mut input = step(STEP_NOTIFICATION_SENT);
        input.rule_name = Some("First line".to_string());
        input.schedule_name = Some("Primary".to_string());
        input.channels = vec![OnCallPageChannel::Sms];
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** is paging **{N}** via SMS at **First line** (Level 1 of 3, schedule **Primary**).")
        );
        input.is_next_in_rotation = true;
        input.rule_count = None;
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** is paging **{N}** via SMS at **First line** (Level 1, next in the **Primary** rotation).")
        );
        input.rule_order = None;
        input.schedule_name = None;
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** is paging **{N}** via SMS at escalation rule **First line**.")
        );
    }

    #[test]
    fn an_answer_names_how_it_came_and_leaves_the_message_out() {
        let mut input = step(STEP_ACKNOWLEDGED);
        input.channels = vec![OnCallPageChannel::Call];
        input.status_message =
            Some("Incident acknowledged by Nitin (nitin@example.com)".to_string());
        assert_eq!(
            step_markdown(&input),
            format!("**{N}** acknowledged the page from on-call policy **{P}** at **Level 1 of 3** via phone call.")
        );
        input.is_observer_page = true;
        assert_eq!(
            step_markdown(&input),
            format!("**{N}** has seen the page from on-call policy **{P}** at **Level 1 of 3** via phone call, as an observer.")
        );
        let mut escalated = step(STEP_PASSED_ON);
        escalated.team_name = Some("Payments team".to_string());
        escalated.channels = vec![OnCallPageChannel::Sms];
        escalated.status_message = Some(PASSED_ON_STATUS_MESSAGE.to_string());
        assert_eq!(
            step_markdown(&escalated),
            format!("**{N}** escalated the page from on-call policy **{P}** at **Level 1 of 3**, as a member of **Payments team**, via SMS.")
        );
    }

    #[test]
    fn a_level_that_paged_nobody_says_why_in_its_own_words() {
        let mut input = step(STEP_SKIPPED);
        input.recipient = None;
        input.status_message = Some(LEVEL_HAS_NO_RESPONDERS_MESSAGE.to_string());
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** paged nobody at **Level 1 of 3**: this escalation rule has no responders, so the next level was paged at once.")
        );
        input.status_message = Some(LEVEL_PAGED_NOBODY_MESSAGE.to_string());
        input.rule_order = Some(3);
        input.rule_name = Some("Level 3".to_string());
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** paged nobody at **Level 3 of 3**.")
        );
        input.status_message = Some(LEVEL_SKIPPED_BY_ESCALATION_MESSAGE.to_string());
        assert_eq!(
            step_markdown(&input),
            format!(
                "On-call policy **{P}** skipped **Level 3 of 3**: the page was escalated past it."
            )
        );
        input.status_message = Some(LEVEL_NOT_DELIVERED_MESSAGE.to_string());
        input.rule_order = Some(1);
        input.rule_name = Some("Level 1".to_string());
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** reached nobody at **Level 1 of 3**: no page was delivered, so the next level was paged at once.")
        );
        input.status_message = Some("Skipped because no one is on call.".to_string());
        input.schedule_name = Some("Primary".to_string());
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** paged nobody at **Level 1 of 3**: nobody was on call in schedule **Primary**.\n\nSkipped because no one is on call.")
        );
    }

    #[test]
    fn a_failure_a_skip_a_merge_and_an_override_read_as_node_reads_them() {
        let mut input = step(STEP_ERROR);
        input.status_message = Some("The page could not go out".to_string());
        input.overridden_user = Some(link("Ana"));
        assert_eq!(
            step_markdown(&input),
            format!("On-call policy **{P}** could not page **{N}** at **Level 1 of 3**.\n\nThey are covering for [Ana](https://oneuptime.example.com/x) (a user override).\n\nThe page could not go out.")
        );
        let mut merged = step(STEP_ALREADY_PAGED);
        merged.status_message =
            Some("Already paged about this by Database, so not paged again.".to_string());
        assert_eq!(
            step_markdown(&merged),
            format!("On-call policy **{P}** did not page **{N}** again at **Level 1 of 3**: on-call policy **Database** is paging them about this already.")
        );
        merged.status_message = Some(
            "Already paged about this by another on-call policy, so not paged again.".to_string(),
        );
        assert!(step_markdown(&merged).contains(": another on-call policy is paging them"));
        merged.status_message = Some("something else".to_string());
        assert!(step_markdown(&merged).contains(": another page is paging them"));
        let mut away = step(STEP_SKIPPED);
        away.status_message = Some("Skipped because this user is away until 2026-10-17 09:00 UTC, and nobody is named to cover for them.".to_string());
        assert_eq!(
            step_markdown(&away),
            format!("On-call policy **{P}** did not page **{N}** at **Level 1 of 3**.\n\nAway until `2026-10-17T09:00:00.000Z`, and nobody is named to cover for them.")
        );
    }

    #[test]
    fn a_notification_told_later_is_a_sentence_of_its_own() {
        let input = step(STEP_NOTIFICATION_SENT);
        let news = |event, channels: Vec<OnCallPageChannel>, again| OnCallPageNotificationNews {
            event,
            channels,
            is_paged_before: again,
            call_outcome: None,
        };
        assert_eq!(
            step_notification_markdown(&input, &news(OnCallPageNotificationEvent::SentLater, vec![OnCallPageChannel::Call], true)),
            format!("On-call policy **{P}** is paging **{N}** again via phone call at **Level 1 of 3**.")
        );
        assert_eq!(
            step_notification_markdown(
                &input,
                &news(
                    OnCallPageNotificationEvent::Failed,
                    vec![OnCallPageChannel::Sms],
                    false
                )
            ),
            format!("On-call policy **{P}** could not page **{N}** via SMS at **Level 1 of 3**.")
        );
        let mut voicemail = news(
            OnCallPageNotificationEvent::NotAnswered,
            vec![OnCallPageChannel::Call],
            false,
        );
        voicemail.call_outcome = Some(CallOutcomeLine::VoicemailMessageLeft);
        assert_eq!(
            step_notification_markdown(&input, &voicemail),
            format!("**{N}** did not answer the phone call from on-call policy **{P}** at **Level 1 of 3**. It went to voicemail, and a message was left.")
        );
        let mut nobody = input.clone();
        nobody.recipient = None;
        assert_eq!(step_notification_markdown(&nobody, &voicemail), "");
        // Most providers do not say whether a message was left.
        voicemail.call_outcome = Some(CallOutcomeLine::Voicemail);
        assert_eq!(
            step_notification_markdown(&input, &voicemail),
            format!("**{N}** did not answer the phone call from on-call policy **{P}** at **Level 1 of 3**. It went to voicemail.")
        );
        assert_eq!(
            step_notification_markdown(
                &input,
                &news(OnCallPageNotificationEvent::Failed, vec![], false)
            ),
            ""
        );
    }

    #[test]
    fn a_direct_page_names_who_started_it() {
        let input = DirectPageStepFeedTextInput {
            status: STEP_NOTIFICATION_SENT.to_string(),
            pager: DirectPagePager {
                workflow_name: Some("Page SRE".to_string()),
                started_by_user: None,
            },
            schedule_name: Some("Primary".to_string()),
            recipient: Some(link("Nitin Kumar")),
            channels: vec![OnCallPageChannel::Sms],
            ..DirectPageStepFeedTextInput::default()
        };
        assert_eq!(
            direct_page_step_markdown(&input),
            format!(
                "Workflow **Page SRE** is paging **{N}** via SMS, on call in schedule **Primary**."
            )
        );
        let mut nobody = input.clone();
        nobody.recipient = None;
        nobody.pager = DirectPagePager::default();
        assert_eq!(
            direct_page_step_markdown(&nobody),
            "OneUptime paged nobody: nobody was on call in schedule **Primary**."
        );
        // An installation that goes by a name of its own is named by it.
        ou_notifications::set_installation_brand(std::sync::Arc::new(|| {
            ou_notifications::InstallationBrand {
                product_name: Some("Acme*Ops".to_string()),
                ..Default::default()
            }
        }));
        assert_eq!(
            direct_page_step_markdown(&nobody),
            r"Acme\*Ops paged nobody: nobody was on call in schedule **Primary**."
        );
        let news = OnCallPageNotificationNews {
            event: OnCallPageNotificationEvent::NotAnswered,
            channels: vec![OnCallPageChannel::Call],
            is_paged_before: false,
            call_outcome: None,
        };
        assert_eq!(
            direct_page_step_notification_markdown(&input, &news),
            format!("**{N}** did not answer the phone call from workflow **Page SRE**.")
        );
    }

    #[test]
    fn lines_are_read_back_as_node_reads_them() {
        assert_eq!(
            read_merged_line(Some(
                "Already paged directly about this by Jane Doe, so not paged again."
            )),
            Some((CoverKind::PersonPage, Some("Jane Doe".to_string())))
        );
        assert_eq!(
            read_merged_line(Some(
                "Already paged about this through the workflow Nightly, so not paged again."
            )),
            Some((CoverKind::WorkflowPage, Some("Nightly".to_string())))
        );
        assert_eq!(read_merged_line(Some("Alert Sent")), None);
        assert_eq!(
            read_call_outcome(Some(
                "Call ID: CA123. The call was not answered: a fax machine picked up."
            )),
            Some(CallOutcomeLine::Fax)
        );
        assert_eq!(
            read_call_outcome(Some("The call was not answered: it went to voicemail.")),
            Some(CallOutcomeLine::Voicemail)
        );
        assert_eq!(
            read_call_outcome(Some("The call was answered and lasted 1 second.")),
            Some(CallOutcomeLine::Answered)
        );
        assert_eq!(
            read_call_outcome(Some("The call was answered and lasted 1 seconds.")),
            None
        );
        assert!(is_passed_on_status_message(Some(
            " Passed on: could not take this page. "
        )));
        assert!(is_passed_on_skip_line(Some(
            "Skipped because they passed this page on."
        )));
        assert_eq!(
            read_away_until(Some(
                "Skipped because this user is away until 2026-10-17 09:00 UTC."
            )),
            Utc.with_ymd_and_hms(2026, 10, 17, 9, 0, 0).single()
        );
        assert_eq!(
            read_away_until(Some("Skipped because this user is away until soon.")),
            None
        );
        assert_eq!(level_name(Some(&" level  2 ".to_string()), 2), None);
        assert_eq!(
            level_name(Some(&"DBA".to_string()), 2),
            Some("DBA".to_string())
        );
        assert_eq!(level_count(3, Some(2)), 3);
    }
}
