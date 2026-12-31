//! What ends an on-call page, and how a person's page says so (Node's
//! `isOnCallPageEndedOnlyByAnAnswer` and `OnCallPageEnding.ts`).
//!
//! The policies OneUptime or a workflow started are over for everybody once anybody
//! acknowledges the record: somebody is on it. A policy a person started, a page a person asked
//! for, an observer's page and a page again are mostly about a record somebody is on already.
//! They go on until one of the people they paged answers them, or the record is resolved.

use crate::escalation::TriggeredRecordKind;
use crate::paging_feed::channels::ON_CALL_PAGE_CHANNELS;
use crate::paging_feed::run_text::RUN_RECORD_HANDLED_MESSAGE_START;
use chrono::Duration;
use ou_notifications::held_messages::HELD;
use ou_notifications::rules::FALLBACK_CLAIM_KEY;

/// What tells whether only an answer ends a run.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct RunOrigin {
    /// Which page again it is; 0 for a run that is none.
    pub(crate) page_again_number: i32,
    /// Whether it pages observers.
    pub(crate) is_observer_page: bool,
    /// Whether a person started it (`triggeredByUserId`).
    pub(crate) is_started_by_person: bool,
    /// Whether a workflow's step started it (`triggeredByWorkflowId`).
    pub(crate) is_started_by_workflow: bool,
}

/// Whether a run goes on when somebody acknowledges its record.
pub(crate) fn ends_only_by_answer(origin: RunOrigin) -> bool {
    origin.page_again_number > 0
        || origin.is_observer_page
        || (origin.is_started_by_person && !origin.is_started_by_workflow)
}

/// [`ends_only_by_answer`] of the run `run` in SQL.
pub(crate) const ENDS_ONLY_BY_ANSWER_SQL: &str = r#"(COALESCE(run."pageAgainNumber", 0) > 0
    OR COALESCE(run."isObserverPage", FALSE)
    OR (run."triggeredByUserId" IS NOT NULL AND run."triggeredByWorkflowId" IS NULL))"#;

/// Whether the person of `page`, a page of the run `run`, may still answer it, in SQL: nobody
/// has, and it [is open](crate::escalation::UserNotificationExecutionStatus::is_open).
pub(crate) const IS_PAGE_OPEN_SQL: &str = r#"(page."acknowledgedAt" IS NULL
    AND (page."status" IN ('Scheduled', 'Started', 'Executing')
        OR (page."status" = 'Completed'
            AND run."status" IN ('Scheduled', 'Started', 'Executing'))))"#;

/// Before `policies` are deleted, and what they paged with them: the pages of other runs that are
/// left to theirs keep what those sent, and go on where they stopped. A page that failed counts as
/// not sent, and so does a rule with a message that is held: that goes with its page.
pub(crate) async fn keep_what_was_sent(
    pool: &sqlx::PgPool,
    policies: &[uuid::Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "UserOnCallLog" AS page
           SET "executedNotificationRules" =
                   COALESCE(page."executedNotificationRules", '{}'::jsonb)
                   || (SELECT COALESCE(jsonb_object_agg(rule."claim", rule."at"), '{}'::jsonb)
                       FROM jsonb_each(other."executedNotificationRules") AS rule("claim", "at")
                       WHERE NOT EXISTS (
                           SELECT 1 FROM "UserOnCallLogTimeline" AS n
                           WHERE n."userNotificationLogId" = other."_id" AND n."status" = $2
                             AND n."deletedAt" IS NULL
                             AND starts_with(rule."claim",
                                             COALESCE(n."userNotificationRuleId"::text, $3)))),
               "updatedAt" = NOW()
           FROM "UserOnCallLog" AS other
           WHERE page."status" = 'Already Paged'
             AND page."deletedAt" IS NULL
             AND other."_id" = page."mergedIntoUserOnCallLogId"
             AND other."onCallDutyPolicyId" = ANY($1)
             AND other."status" <> 'Error'
             AND other."executedNotificationRules" IS NOT NULL"#,
    )
    .bind(policies)
    .bind(HELD)
    .bind(FALLBACK_CLAIM_KEY)
    .execute(pool)
    .await
    .map(|_| ())
}

/// Why a page that goes on until it is answered is over: somebody it paged answered it.
pub(crate) fn answered_reason(page_again_number: i32) -> &'static str {
    if page_again_number > 0 {
        "this page again is acknowledged"
    } else {
        "this page is acknowledged"
    }
}

/// "Execution completed because incident is acknowledged.": how a person's page that is over
/// says why. The Dashboard reads these lines back to word them in the reader's language
/// (`OnCallLogLine.ts`), so the reasons are Node's to the letter: "`noun` is acknowledged", "is
/// resolved", "is deleted", or an [`answered_reason`].
pub(crate) fn page_ended_message(reason: &str) -> String {
    format!("{RUN_RECORD_HANDLED_MESSAGE_START}{reason}.")
}

/// "Execution completed because alert is deleted.": what a run and its pages say once the `noun`
/// they are about is gone (`getOnCallPageRecordDeletedMessage`).
pub(crate) fn record_deleted_message(noun: &str) -> String {
    page_ended_message(&deleted_reason(noun))
}

/// Why a page is over whose record is gone.
pub(crate) fn deleted_reason(noun: &str) -> String {
    format!("{noun} is deleted")
}

/// Why a page is over whose record is resolved.
pub(crate) fn resolved_reason(noun: &str) -> String {
    format!("{noun} is resolved")
}

/// Why a page is over whose record somebody acknowledged.
pub(crate) fn acknowledged_reason(noun: &str) -> String {
    format!("{noun} is acknowledged")
}

/// "Incident acknowledged by Ana Lopez (ana@example.com)": what a page its person acknowledged
/// says, with its run and the run's line that paged them (`getOnCallPageAcknowledgedByMessage`).
/// The Dashboard reads it back too.
pub(crate) fn acknowledged_by_message(kind: TriggeredRecordKind, who: &str) -> String {
    format!("{} acknowledged by {who}", kind.label())
}

/// How [`page_answered_message`] starts. No other line does.
pub(crate) const PAGE_ANSWERED_MESSAGE_START: &str = "Page answered by ";

/// "Page answered by Ben Kahn (ben@example.com).": what a page says that its person answered once
/// somebody else had acknowledged its record, or it was resolved, with the run's line that paged
/// them. Only the page of whoever acknowledged the record says so of them.
pub(crate) fn page_answered_message(who: &str) -> String {
    format!("{PAGE_ANSWERED_MESSAGE_START}{who}.")
}

/// "Seen by Ana Lopez (ana@example.com), paged as an observer. The alert is not acknowledged by
/// this.": what an observer's page says once they marked it as seen, with its run and the run's
/// line that paged them (`getOnCallObserverPageSeenMessage`).
pub(crate) fn seen_by_observer_message(noun: &str, who: &str) -> String {
    format!("Seen by {who}, paged as an observer. The {noun} is not acknowledged by this.")
}

/// What a page of somebody says whose on-call policy was deleted.
pub(crate) const PAGE_POLICY_DELETED_MESSAGE: &str =
    "Stopped because the on-call duty policy was deleted.";

/// "Test page acknowledged by Ana Lopez (ana@example.com) by SMS after 14 seconds."
/// (`getOnCallTestPageAcknowledgedMessage`): `from`, the channel of the message they answered and
/// how long after it went out, when they answered one.
pub(crate) fn test_page_acknowledged_message(who: &str, from: Option<(&str, Duration)>) -> String {
    let by_and_after = from.map_or_else(String::new, |(channel, after)| {
        let channel: String = channel.split_whitespace().collect();
        let by = ON_CALL_PAGE_CHANNELS
            .iter()
            .find(|info| info.value.replace(' ', "").eq_ignore_ascii_case(&channel))
            .map(|info| format!(" by {}", info.name))
            .unwrap_or_default();
        format!("{by} after {}", answer_time(after))
    });
    format!("Test page acknowledged by {who}{by_and_after}.")
}

/// How long an answer took: seconds under two minutes, else minutes
/// (`describeOnCallTestPageAnswerTime`).
fn answer_time(after: Duration) -> String {
    let seconds = (after.num_milliseconds().max(0) + 500) / 1000;
    match seconds {
        1 => "1 second".to_string(),
        0..120 => format!("{seconds} seconds"),
        _ => format!("{} minutes", (seconds + 30) / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_what_a_person_asked_for_goes_on_after_the_record_is_acknowledged() {
        let of_a_record = RunOrigin::default();
        let by_hand = RunOrigin {
            is_started_by_person: true,
            ..of_a_record
        };
        let by_a_workflow = RunOrigin {
            is_started_by_workflow: true,
            ..of_a_record
        };
        // A workflow somebody started by hand names them beside itself.
        let by_a_workflow_for_a_person = RunOrigin {
            is_started_by_workflow: true,
            ..by_hand
        };
        let observers = RunOrigin {
            is_observer_page: true,
            ..of_a_record
        };
        let again = RunOrigin {
            page_again_number: 2,
            ..of_a_record
        };
        let goes_on = [by_hand, observers, again];
        let is_over = [of_a_record, by_a_workflow, by_a_workflow_for_a_person];
        assert!(goes_on.into_iter().all(ends_only_by_answer));
        assert!(!is_over.into_iter().any(ends_only_by_answer));
    }

    #[test]
    fn a_page_says_why_it_is_over_in_the_words_the_dashboard_reads() {
        assert_eq!(
            page_ended_message("alert episode is resolved"),
            "Execution completed because alert episode is resolved."
        );
        assert_eq!(
            page_ended_message(answered_reason(0)),
            "Execution completed because this page is acknowledged."
        );
        assert_eq!(
            page_ended_message(answered_reason(1)),
            "Execution completed because this page again is acknowledged."
        );
    }

    #[test]
    fn an_answered_page_names_who_answered_it_and_a_test_page_how_and_after_how_long() {
        let ana = "Ana Lopez (ana@example.com)";
        assert_eq!(
            acknowledged_by_message(TriggeredRecordKind::AlertEpisode, ana),
            "Alert Episode acknowledged by Ana Lopez (ana@example.com)"
        );
        assert_eq!(
            page_answered_message(ana),
            "Page answered by Ana Lopez (ana@example.com)."
        );
        let tested = |from| test_page_acknowledged_message(ana, from);
        let start = "Test page acknowledged by Ana Lopez (ana@example.com)";
        for (channel, after, end) in [
            ("SMS", Duration::seconds(14), " by SMS after 14 seconds."),
            (
                "Call",
                Duration::milliseconds(900),
                " by phone call after 1 second.",
            ),
            (
                "Push",
                Duration::seconds(-2),
                " by push notification after 0 seconds.",
            ),
            (
                "MicrosoftTeams",
                Duration::seconds(119),
                " by Microsoft Teams after 119 seconds.",
            ),
            (
                "Custom Channel",
                Duration::seconds(150),
                " by custom channel after 3 minutes.",
            ),
        ] {
            assert_eq!(tested(Some((channel, after))), format!("{start}{end}"));
        }
        assert_eq!(tested(None), format!("{start}."));
    }
}
