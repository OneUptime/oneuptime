//! What the on-call logs say (#18054). `tests/fixtures/on_call_log_lines.json` lists every line
//! that this server writes into the status message of a run, of a step, of a person's page and of
//! a notification of it that is on its way.
//! The Dashboard's own code is asked whether it reads each of them, and says it in the reader's
//! language, by `Tests/App/Dashboard/RustOnCallLogLines.test.ts` of `packages/Common`. Why a run
//! waits is not in the list: `policy_runs/run_wait.rs` and
//! `Tests/Types/OnCallDutyPolicy/OnCallDutyPolicyRunWaitReason.test.ts` hold those lines.

use super::direct_page::{
    direct_page_paging_message, DIRECT_PAGE_FAILED_MESSAGE, DIRECT_PAGE_NOBODY_PAGED_MESSAGE,
    DIRECT_PAGE_PAGING_STARTED_MESSAGE,
};
use super::*;
use crate::hooks::ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE;
use crate::live_notifications::test_page_facts::UNREADABLE_TEST_MESSAGE;
use crate::live_notifications::without_rule::lines_without_rule;
use crate::live_notifications::{
    line_given_up, line_while_waiting, DispatchChannel, METHOD_IS_GONE,
    WAITING_FOR_LATER_RULES_MESSAGE,
};
use crate::paging_feed::run_text::{
    page_again_status_message, run_ended_while_waiting_message, run_record_handled_message,
    run_record_resolved_message, PAGE_NAMES_NO_RECORD_MESSAGE, RUN_EVERYBODY_PASSED_ON_MESSAGE,
};
use crate::policy_runs::execute_pending::{
    PendingRecordKind, POLICY_ARCHIVED_STOPPED_MESSAGE, POLICY_DELETED_NOT_STARTED_MESSAGE,
    POLICY_DELETED_STOPPED_MESSAGE,
};
use crate::policy_runs::page_endings::{
    acknowledged_by_message, acknowledged_reason, answered_reason, page_answered_message,
    page_ended_message, record_deleted_message, seen_by_observer_message,
    test_page_acknowledged_message, PAGE_POLICY_DELETED_MESSAGE,
};
use crate::policy_runs::retries::{FailedTries, DATABASE_FAILED};
use crate::policy_runs::stuck::{
    ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE, ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE,
    ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE, ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
};
use crate::policy_runs::user_on_call_pending::{every_because, NO_LONGER_MEMBER_MESSAGE};
use chrono::TimeZone;
use ou_notifications::another_try::{AnotherTry, NotSent, DATABASE_NOT_READ};
use ou_notifications::held_messages::{held_line, HeldBecame, LimitedChannel};
use ou_notifications::rules::{
    get_on_call_page_merge_taken_over_message, get_on_call_page_merged_line, OnCallPageCoverKind,
    OnCallPageCoverName,
};
use serde_json::{json, Value};

const LISTED: &str = include_str!("../../tests/fixtures/on_call_log_lines.json");

const WHO: &str = "Ada Lovelace (ada@example.com)";

const KINDS: [(PendingRecordKind, TriggeredRecordKind); 4] = [
    (PendingRecordKind::Incident, TriggeredRecordKind::Incident),
    (PendingRecordKind::Alert, TriggeredRecordKind::Alert),
    (
        PendingRecordKind::IncidentEpisode,
        TriggeredRecordKind::IncidentEpisode,
    ),
    (
        PendingRecordKind::AlertEpisode,
        TriggeredRecordKind::AlertEpisode,
    ),
];

/// Ten tries in a row that failed, a few minutes apart.
fn failed_tries() -> Option<FailedTries> {
    let first = Utc.with_ymd_and_hms(2026, 12, 14, 9, 0, 0).single()?;
    (0..10).fold(None, |earlier, index| {
        let at = first + Duration::minutes(4 * index);
        Some(FailedTries::with_one_more(earlier, at, DATABASE_FAILED))
    })
}

/// The lines of a run that pages about a record.
fn of_runs(failed: &FailedTries) -> Vec<String> {
    let mut lines: Vec<String> = [
        ON_CALL_RUN_SCHEDULED_MESSAGE,
        ON_CALL_RUN_EXECUTION_STARTED_MESSAGE,
        RUN_FIRST_LEVEL_PAGED_MESSAGE,
        DIRECT_PAGE_PAGING_STARTED_MESSAGE,
        DIRECT_PAGE_NOBODY_PAGED_MESSAGE,
        ON_CALL_POLICY_RUN_TIMED_OUT_MESSAGE,
        ON_CALL_POLICY_RUN_NEVER_STARTED_MESSAGE,
        ON_CALL_DIRECT_PAGE_TIMED_OUT_MESSAGE,
        ON_CALL_DIRECT_PAGE_NEVER_STARTED_MESSAGE,
        NOBODY_LATER_PAGED_MESSAGE,
        DIRECT_PAGE_FAILED_MESSAGE,
        POLICY_DELETED_NOT_STARTED_MESSAGE,
        POLICY_DELETED_STOPPED_MESSAGE,
        RUN_WENT_THROUGH_EVERY_RULE_MESSAGE,
        RUN_EVERYBODY_PASSED_ON_MESSAGE,
        RUN_NOBODY_NOTIFIED_MESSAGE,
        RUN_NOBODY_REACHED_MESSAGE,
        POLICY_HAS_NO_ESCALATION_RULES_MESSAGE,
        ON_CALL_POLICY_ARCHIVED_NOT_EXECUTED_MESSAGE,
        POLICY_ARCHIVED_STOPPED_MESSAGE,
        PAGE_NAMES_NO_RECORD_MESSAGE,
    ]
    .map(str::to_string)
    .into();
    lines.push(format!("{PAGING_LEVEL_MESSAGE_START}'Level 1'."));
    lines.push(page_answered_message(WHO));
    lines.extend([1, 3].map(direct_page_paging_message));
    lines.extend([(1, 30), (2, 60), (5, 90)].map(|(n, after)| page_again_status_message(n, after)));
    for (kind, triggered_by) in KINDS {
        let noun = kind.noun();
        lines.extend([
            run_record_handled_message(noun),
            run_ended_while_waiting_message(noun),
            run_record_resolved_message(noun),
            record_deleted_message(noun),
            acknowledged_by_message(triggered_by, WHO),
            seen_by_observer_message(noun, WHO),
            failed.ending_of_run(Some(noun), false),
            failed.ending_of_run(Some(noun), true),
        ]);
    }
    lines
}

/// What a test page says once somebody acknowledged it: from one of its messages, and elsewhere.
fn of_an_acknowledged_test() -> [String; 2] {
    [Some(("SMS", Duration::seconds(14))), None]
        .map(|from| test_page_acknowledged_message(WHO, from))
}

/// The lines of the run of a test page.
fn of_test_runs(failed: &FailedTries) -> Vec<String> {
    let mut lines: Vec<String> = [
        ON_CALL_RUN_EXECUTION_STARTED_MESSAGE,
        DIRECT_PAGE_PAGING_STARTED_MESSAGE,
        TEST_PAGE_SENT_TO_ONE_MESSAGE,
        TEST_PAGE_REACHED_NOBODY_MESSAGE,
        TEST_PAGE_SENT_TO_FIRST_LEVEL_MESSAGE,
        RUN_FIRST_LEVEL_PAGED_MESSAGE,
        TEST_PAGE_FIRST_LEVEL_REACHED_NOBODY_MESSAGE,
        TEST_PAGE_ENDED_UNANSWERED_MESSAGE,
        TEST_PAGE_WENT_THROUGH_EVERY_LEVEL_MESSAGE,
        RUN_NOBODY_NOTIFIED_MESSAGE,
        RUN_NOBODY_REACHED_MESSAGE,
        POLICY_HAS_NO_ESCALATION_RULES_MESSAGE,
    ]
    .map(str::to_string)
    .into();
    lines.extend([false, true].map(|was_paging| failed.ending_of_run(None, was_paging)));
    lines.extend(of_an_acknowledged_test());
    lines
}

/// What a page says whose SMS or call was held for a summary (#14381), and what became of it.
fn of_held_pages() -> Vec<String> {
    let at = DateTime::UNIX_EPOCH + Duration::days(20_000);
    let of_channel = |(channel, pages, failure)| {
        let held = held_line(channel, (10, 5), at);
        let became = [
            HeldBecame::NotSentYet {
                due: at,
                why: failure,
            },
            HeldBecame::SentInSummary { at, pages },
            HeldBecame::SentByEmail { at, pages },
            HeldBecame::SentItself { at },
            HeldBecame::NotNeeded,
            HeldBecame::NotDelivered(failure),
            HeldBecame::NotAnswered("Call ID: CA1342fe. The call was not answered: it rang out."),
        ];
        let became = became.map(|became| became.line(&held));
        [vec![held], became.into()].concat()
    };
    [
        (LimitedChannel::Sms, 12, "Error sending SMS."),
        (LimitedChannel::Call, 1, "Error making call."),
    ]
    .into_iter()
    .flat_map(of_channel)
    .collect()
}

/// The lines of a run's steps, and of the pages of the people they paged.
fn of_steps(failed: &FailedTries) -> Vec<String> {
    let mut lines: Vec<String> = [
        PAGE_SCHEDULED_MESSAGE,
        SENDING_NOTIFICATION_TO_USER_MESSAGE,
        ON_CALL_PAGE_SENT_STATUS_MESSAGE,
        PASSED_ON_STATUS_MESSAGE,
        LEVEL_HAS_NO_RESPONDERS_MESSAGE,
        LEVEL_PAGED_NOBODY_MESSAGE,
        LEVEL_NOT_DELIVERED_MESSAGE,
        LEVEL_SKIPPED_BY_ESCALATION_MESSAGE,
        PAGE_NAMES_NO_RECORD_MESSAGE,
        NO_LONGER_MEMBER_MESSAGE,
        WAITING_FOR_LATER_RULES_MESSAGE,
        PAGE_POLICY_DELETED_MESSAGE,
    ]
    .map(str::to_string)
    .into();
    lines.extend([Some("Level 1"), None].map(page_not_sent_message));
    lines.extend(of_held_pages());
    let skipped = [
        SkipReason::Away(DateTime::UNIX_EPOCH + Duration::days(20_000)),
        SkipReason::NotAProjectMember,
        SkipReason::NobodyOnCall,
        SkipReason::NobodyNextInRotation,
        SkipReason::EmptyTeam,
        SkipReason::PassedOn,
        SkipReason::NamedAlready,
    ];
    lines.extend(skipped.map(SkipReason::line));
    let (opted_out, without_rule) = lines_without_rule();
    lines.push(opted_out);
    lines.extend(without_rule);
    lines.push(page_answered_message(WHO));
    lines.extend([0, 1].map(|page_again| page_ended_message(answered_reason(page_again))));
    for (kind, triggered_by) in KINDS {
        let noun = kind.noun();
        lines.extend([
            page_ended_message(&acknowledged_reason(noun)),
            run_record_resolved_message(noun),
            record_deleted_message(noun),
            acknowledged_by_message(triggered_by, WHO),
            seen_by_observer_message(noun, WHO),
            failed.ending_of_page(Some(noun)),
        ]);
    }
    for (kind, name) in [
        (OnCallPageCoverKind::Policy, Some("Payments")),
        (OnCallPageCoverKind::Policy, None),
        (OnCallPageCoverKind::PersonPage, Some("Bob Kahn")),
        (OnCallPageCoverKind::WorkflowPage, Some("Page the shop")),
    ] {
        lines.push(get_on_call_page_merged_line(&OnCallPageCoverName {
            kind,
            name: name.map(str::to_string),
        }));
        let taken_over = [false, true]
            .map(|is_direct| get_on_call_page_merge_taken_over_message(name, is_direct));
        lines.extend(taken_over);
    }
    lines
}

/// The lines of a test page's steps, and of the page itself.
fn of_test_steps(failed: &FailedTries) -> Vec<String> {
    let mut lines = vec![
        PAGE_SCHEDULED_MESSAGE.to_string(),
        SENDING_NOTIFICATION_TO_USER_MESSAGE.to_string(),
        TEST_PAGE_RULES_RAN_MESSAGE.to_string(),
        UNREADABLE_TEST_MESSAGE.to_string(),
        failed.ending_of_page(None),
    ];
    lines.extend(lines_without_rule().1);
    lines.extend(of_an_acknowledged_test());
    lines
}

/// What a notification of a page says while it is on its way and while it waits for its next try,
/// and once it is not sent again. What a try came to is among the lines of
/// `ou-notifications` (`message_lines.json`).
fn of_notifications() -> Result<Vec<String>, &'static str> {
    let waiting = |another_try| {
        line_while_waiting(&NotSent {
            why: DATABASE_NOT_READ.to_string(),
            another_try,
        })
    };
    let not_sent = waiting(AnotherTry::Soon).ok_or("it does not wait")?;
    let not_known = waiting(AnotherTry::Seldom).ok_or("it does not wait")?;
    let to = [
        (DispatchChannel::Email, "ada@example.com"),
        (DispatchChannel::Sms, "+14155550100"),
        (DispatchChannel::Call, "+14155550100"),
        (DispatchChannel::WhatsApp, "+14155550100"),
        (DispatchChannel::Telegram, "42"),
        (DispatchChannel::Slack, "U1"),
        (DispatchChannel::MicrosoftTeams, "29:1"),
        (DispatchChannel::Mattermost, "ada"),
        (DispatchChannel::Webhook, "https://example.com"),
        (DispatchChannel::Push, "Pixel 9"),
    ];
    let on_its_way = DispatchChannel::Push.sending_message("Pixel 9", 2);
    let mut lines = to
        .map(|(channel, to)| channel.sending_message(to, 0))
        .to_vec();
    lines.extend([
        line_given_up(&not_sent, METHOD_IS_GONE),
        line_given_up(&not_known, METHOD_IS_GONE),
        line_given_up(&on_its_way, METHOD_IS_GONE),
    ]);
    lines.extend(
        every_because()
            .iter()
            .map(|because| line_given_up(&on_its_way, because)),
    );
    lines.extend([on_its_way, not_sent, not_known]);
    Ok(lines)
}

/// A line that changes, or a new one, is to be put in the list as well, where the Dashboard's
/// code is asked about it. The message of this test shows the list as it is to be.
#[test]
fn every_line_is_listed_for_the_dashboards_readers() -> Result<(), Box<dyn std::error::Error>> {
    let failed = failed_tries().ok_or("no failed tries")?;
    let lines = json!({
        "runs": of_runs(&failed),
        "testRuns": of_test_runs(&failed),
        "steps": of_steps(&failed),
        "testSteps": of_test_steps(&failed),
        "notifications": of_notifications()?,
    });
    let listed: Value = serde_json::from_str(LISTED)?;
    assert!(listed == lines, "the list of lines is to be:\n{lines:#}");
    Ok(())
}
