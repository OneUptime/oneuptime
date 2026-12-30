//! One run of a due cost report's send: what the send did by now, and whom it reached.
//!
//! A report that is due is gone on with, run after run, until it is with everyone
//! ([`BegunNotice`]). A run passes over those whom the runs before it reached, and what it says of
//! the send counts them.
//!
//! The Dashboard has each of the sentences a run says in its reader's language:
//! `packages/Common/Types/Cloud/CloudCostReportSendErrors.ts`.

use super::sender::SendResult;
use chrono::{DateTime, Utc};
use ou_notifications::workspace_channel_posts::ChannelResult;
use ou_workers::begun_notices::BegunNotice;
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use std::collections::BTreeMap;

/// What a send says of those whose report could not be read.
const TRIED_AGAIN: &str = "OneUptime tries again every minute until the next one is due.";

/// Somebody, or somewhere, a report goes to.
#[derive(Debug, Clone, Copy)]
pub(super) enum Reader<'a> {
    /// The person of this ID, who gets the whole report.
    Person(&'a str),
    /// A person, and the cost group whose section they get.
    Section(&'a str, &'a str),
    Address(&'a str),
    SlackChannel(&'a str),
    TeamsChannel(&'a str),
}

impl Reader<'_> {
    /// How they are noted: the first word is what they are, which [`add`] reads.
    fn noted(self) -> String {
        match self {
            Self::Person(user) => format!("person {user}"),
            Self::Section(user, group) => format!("section {group} {user}"),
            Self::Address(address) => format!("address {address}"),
            Self::SlackChannel(channel) => format!("slack {channel}"),
            Self::TeamsChannel(channel) => format!("teams {channel}"),
        }
    }
}

/// One run of the send of a due report.
#[derive(Debug)]
pub(super) struct Run<'a> {
    /// What the send did, the runs before this one included.
    pub(super) result: SendResult,
    pool: &'a PgPool,
    notice: &'a BegunNotice,
    /// Everyone an earlier run tried, with what kept the report from them.
    tried_before: BTreeMap<String, Option<String>>,
    deadline: Option<&'a JobDeadline>,
    is_out_of_time: bool,
    /// Why the first of those was not reached whom the run leaves to the next one.
    left: Option<String>,
}

impl<'a> Run<'a> {
    /// A run of the due report `notice`, which ends at `deadline`.
    pub(super) async fn of(
        pool: &'a PgPool,
        notice: &'a BegunNotice,
        deadline: Option<&'a JobDeadline>,
    ) -> Result<Self, sqlx::Error> {
        let tried_before = notice.readers(pool).await?;
        let mut result = SendResult::new(notice.due_at);
        for (reader, problem) in &tried_before {
            add(&mut result, reader, problem.clone());
        }
        if let Some(due_at) = notice.given_up_due_at {
            result.errors.push(did_not_reach_everyone(due_at));
        }
        Ok(Self {
            result,
            pool,
            notice,
            tried_before,
            deadline,
            is_out_of_time: false,
            left: None,
        })
    }

    /// Whether the time for this run is over. What is left is the next run's.
    pub(super) fn is_out_of_time(&mut self) -> bool {
        self.is_out_of_time |= self.deadline.is_some_and(JobDeadline::has_passed);
        self.is_out_of_time
    }

    /// Whether nobody is left to the next run.
    pub(super) fn is_whole(&self) -> bool {
        self.left.is_none() && !self.is_out_of_time
    }

    /// Why somebody could not be sent theirs, and is left to the next run.
    pub(super) fn left(&self) -> Option<&str> {
        self.left.as_deref()
    }

    /// Leaves to the next run those of whom the result says `what`: `error` kept theirs from them.
    pub(super) fn leave(&mut self, what: &str, error: impl std::fmt::Display) {
        self.result.errors.push(format!("{what} {TRIED_AGAIN}"));
        self.left.get_or_insert_with(|| error.to_string());
    }

    /// [`Self::leave`], of the reader the send calls `who`.
    pub(super) fn leave_reader(&mut self, who: &str, error: impl std::fmt::Display) {
        self.leave(&format!("{who}: The report could not be read."), error);
    }

    /// Whether a run before this one sent `reader` the report, or tried to.
    pub(super) fn has_tried(&self, reader: Reader<'_>) -> bool {
        self.tried_before.contains_key(&reader.noted())
    }

    /// Notes that `reader`, whom the send calls `who`, is sent the report now. False when they
    /// are not: an earlier run sent it, or it cannot be noted.
    pub(super) async fn takes(&mut self, reader: Reader<'_>, who: &str) -> bool {
        match self.notice.take(self.pool, &reader.noted()).await {
            Ok(is_first) => is_first,
            Err(error) => {
                self.leave_reader(who, error);
                false
            }
        }
    }

    /// Counts `reader`, whom the report reached.
    pub(super) fn reached(&mut self, reader: Reader<'_>) {
        add(&mut self.result, &reader.noted(), None);
    }

    /// Says what kept the report from `reader`, who was taken. No later run tries them again.
    pub(super) async fn missed(&mut self, reader: Reader<'_>, problem: String) {
        let noted = reader.noted();
        let missed = self.notice.miss(self.pool, &noted, &problem).await;
        self.log_unless_noted(missed);
        add(&mut self.result, &noted, Some(problem));
    }

    /// Leaves `reader`, who was taken and whom the send calls `who`, to the next run: `error`
    /// kept the report from being sent to them.
    pub(super) async fn give_back(&mut self, reader: Reader<'_>, who: &str, error: String) {
        let given_back = self.notice.give_back(self.pool, &reader.noted()).await;
        self.log_unless_noted(given_back);
        self.leave_reader(who, error);
    }

    fn log_unless_noted(&self, noted: Result<(), sqlx::Error>) {
        if let Err(error) = noted {
            tracing::error!(
                cloud_cost_report_id = %self.notice.about,
                %error,
                "It could not be noted that a reader was not sent a cloud cost report"
            );
        }
    }
}

/// Adds to `result` what became of a reader, by how they are `noted`: they were reached, or
/// `problem` kept the report from them.
fn add(result: &mut SendResult, noted: &str, problem: Option<String>) {
    let (what, who) = noted.split_once(' ').unwrap_or((noted, ""));
    match (what, problem) {
        ("person", _) => result.people += 1,
        ("section", _) => result.group_sections += 1,
        ("address", None) => result.addresses += 1,
        ("address", Some(problem)) => result.errors.push(format!("{who}: {problem}")),
        (_, reason) => result.count_channel(ChannelResult {
            channel_name: who.to_owned(),
            channel_id: None,
            thread_id: None,
            is_posted: reason.is_none(),
            reason,
        }),
    }
}

/// What the send after it says of the report that was due at `due_at` and was given up.
fn did_not_reach_everyone(due_at: DateTime<Utc>) -> String {
    format!(
        "The report that was due on {} did not reach everyone before this one was due.",
        due_at.format("%Y-%m-%d %H:%M UTC")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_workers::begun_notices::BegunNoticeKind;
    use uuid::Uuid;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn give_back_releases_taken_reader_for_subsequent_run_pg() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let report_id = Uuid::new_v4();
        let now = Utc::now();
        let mut conn = pool.acquire().await?;
        BegunNotice::begin(
            &mut conn,
            BegunNoticeKind::CloudCostReport,
            report_id,
            now,
            now,
        )
        .await?;
        drop(conn);
        let notice = BegunNotice::next(&pool, BegunNoticeKind::CloudCostReport, now)
            .await?
            .ok_or("expected begun notice")?;

        let mut run = Run::of(&pool, &notice, None).await?;
        let reader = Reader::Person("user-1");
        assert!(run.takes(reader, "Ada").await);
        // Taking again in the same run returns false while claimed
        assert!(!run.takes(reader, "Ada").await);

        // give_back removes the taken claim and records the retryable failure
        run.give_back(reader, "Ada", "notification preferences unread".to_string())
            .await;
        assert!(!run.is_whole());
        assert_eq!(run.left(), Some("notification preferences unread"));
        assert!(run
            .result
            .errors
            .iter()
            .any(|e| e.contains("Ada") && e.contains(TRIED_AGAIN)));

        // A later run can now take the same reader again
        let mut next_run = Run::of(&pool, &notice, None).await?;
        assert!(!next_run.has_tried(reader));
        assert!(next_run.takes(reader, "Ada").await);
        Ok(())
    }
}
