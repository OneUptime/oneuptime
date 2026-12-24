//! What ends an on-call page, and how a person's page says so (Node's
//! `isOnCallPageEndedOnlyByAnAnswer` and `OnCallPageEnding.ts`).
//!
//! The policies OneUptime or a workflow started are over for everybody once anybody
//! acknowledges the record: somebody is on it. A policy a person started, a page a person asked
//! for, an observer's page and a page again are mostly about a record somebody is on already.
//! They go on until one of the people they paged answers them, or the record is resolved.

use crate::paging_feed::run_text::RUN_RECORD_HANDLED_MESSAGE_START;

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
/// not sent.
pub(crate) async fn keep_what_was_sent(
    pool: &sqlx::PgPool,
    policies: &[uuid::Uuid],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "UserOnCallLog" AS page
           SET "executedNotificationRules" =
                   COALESCE(page."executedNotificationRules", '{}'::jsonb)
                   || other."executedNotificationRules",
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
}
