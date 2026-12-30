//! Notifications of a page that did not go out yet. A reason that passes kept them - the mail
//! server was away, a setting could not be read, a provider had a failure of its own - or
//! OneUptime stopped while they were on their way. Each stays "Sending", its line says that it is
//! tried again, and why, and the job that runs every minute sends it again
//! (`policy_runs::user_on_call_pending`): until it went out, was refused for good, or nobody
//! needs it any more.

use super::delivery::{NotificationToSend, PageToSend};
use super::{
    fit, DispatchChannel, DispatchTargetMethod, LiveNotificationDispatcher, LoadedPageRow,
};
use crate::paging_feed::PagingFeed;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_notifications::another_try::{AnotherTry, NotSent};
use ou_runtime::job_places::WaitsOutside;
use ou_workers::user_notifications::{record_timeline_send_result_from, SendResultObserver};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How the line of a notification begins that nobody took yet; what its last try came to follows.
pub(crate) const NOT_SENT_YET: &str =
    "Not sent yet. OneUptime tries again until the page is answered. Last try: ";

/// The same for one that was handed over without an answer.
pub(crate) const NOT_KNOWN_YET: &str = "It is not known whether this arrived. OneUptime sends it again until the page is answered. Last try: ";

/// Why a notification is not sent again whose method the person no longer has.
pub(crate) const METHOD_IS_GONE: &str = "this way to reach the person is no longer set up";

/// The most characters a notification's line holds.
const LONGEST_LINE: usize = 500;

/// The waits before what became of a notification is written again when the database fails.
pub(super) const WAITS_FOR_THE_DATABASE: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(20),
];

/// What the line of a notification that is "Sending" says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Line<'a> {
    /// Nobody took it yet. What the last try came to.
    NotSentYet(&'a str),
    /// It was handed over without an answer. What the last try came to.
    NotKnownYet(&'a str),
    /// It is on its way, or was when OneUptime stopped.
    OnItsWay,
}

impl<'a> Line<'a> {
    fn read(line: &'a str) -> Self {
        if let Some(last_try) = line.strip_prefix(NOT_SENT_YET) {
            Self::NotSentYet(last_try)
        } else if let Some(last_try) = line.strip_prefix(NOT_KNOWN_YET) {
            Self::NotKnownYet(last_try)
        } else {
            Self::OnItsWay
        }
    }

    /// Whether it says that the notification is tried again.
    const fn waits(self) -> bool {
        !matches!(self, Self::OnItsWay)
    }

    /// What it says once the notification is not sent again, `because`.
    fn ending(self, because: &str) -> String {
        match self {
            Self::NotSentYet(last_try) => {
                format!("Not sent, and not tried again because {because}. Last try: {last_try}")
            }
            Self::NotKnownYet(last_try) => format!(
                "It is not known whether this arrived. It is not sent again because {because}. Last try: {last_try}"
            ),
            Self::OnItsWay => format!(
                "OneUptime stopped while this was on its way, so it may not have arrived. It is not sent again because {because}."
            ),
        }
    }
}

/// What the `line` of a notification becomes once it is not sent again, `because`.
pub(crate) fn line_given_up(line: &str, because: &str) -> String {
    Line::read(line).ending(because)
}

/// What the line of a notification says while it waits for its next try; none for one that was
/// refused for good.
pub(crate) fn line_while_waiting(not_sent: &NotSent) -> Option<String> {
    let start = match not_sent.another_try {
        AnotherTry::Never => return None,
        AnotherTry::Soon => NOT_SENT_YET,
        AnotherTry::Seldom => NOT_KNOWN_YET,
    };
    Some(format!("{start}{}", last_try(not_sent)))
}

/// What a try came to, for a line that says that another one follows: who reads it has nothing to
/// try, OneUptime does.
pub(super) fn last_try(not_sent: &NotSent) -> String {
    not_sent
        .why
        .replace(" Try again in a few minutes.", "")
        .replace(", then try again in a few minutes.", ".")
}

/// Whether a notification did not go out so far, and is tried again.
pub(crate) fn waits_for_its_next_try(status: Option<&str>, line: Option<&str>) -> bool {
    status == Some("Sending") && line.is_some_and(|line| Line::read(line).waits())
}

/// A notification that is due to be sent again, as its row says.
#[derive(Debug, Clone)]
pub(crate) struct DueAgain {
    pub(crate) id: Uuid,
    pub(crate) page_id: Uuid,
    pub(crate) rule_id: Option<Uuid>,
    /// Which of the person's methods it goes to; none when that is gone.
    pub(crate) method: Option<(DispatchChannel, Uuid)>,
    pub(crate) line: String,
    /// When its row was written last: whoever takes it takes it as it was then.
    pub(crate) written_at: DateTime<Utc>,
    pub(crate) repeat_number: u32,
}

/// Tells the feed of a run's pages of each send result a `ChannelDispatcher` writes.
#[derive(Debug)]
pub(super) struct FeedOfSendResults {
    pub(super) feed: PagingFeed,
    /// The notifications of which the feed said already that they could not be sent.
    pub(super) told_before: HashSet<Uuid>,
}

#[async_trait]
impl SendResultObserver for FeedOfSendResults {
    async fn send_result_written(&self, timeline_id: Uuid, status: &str, status_before: &str) {
        let before = if self.told_before.contains(&timeline_id) {
            "Error"
        } else {
            status_before
        };
        self.feed
            .notification_status_written(timeline_id, status, Some(before))
            .await;
    }
}

impl LiveNotificationDispatcher {
    /// Writes what became of the notification `id` of the page `of`, and tells the feed of it.
    /// One that another try may bring out stays "Sending" and says why, but for a test page:
    /// whoever sends that sees at once what is wrong. What its line says when it did not go out.
    pub(super) async fn write_what_became(
        &self,
        of: &PageToSend,
        id: Uuid,
        result: Result<String, NotSent>,
    ) -> Option<String> {
        let (status, line) = match result {
            Ok(line) => ("Sent", line),
            Err(not_sent) => match line_while_waiting(&not_sent) {
                Some(line) if !of.page.is_test_page => ("Sending", line),
                _ => ("Error", not_sent.why),
            },
        };
        let before = self.write_result(id, status, &line).await;
        let not_taken = (status != "Sent").then_some(line);
        let Some(feed) = &self.paging_feed else {
            return not_taken;
        };
        let was_told = of.told_before.contains(&id);
        match before {
            Some(_) if status == "Sending" => {
                if !was_told {
                    feed.notification_waits(id).await;
                }
            }
            Some(before) => {
                let before = if was_told { "Error" } else { before.as_str() };
                feed.notification_status_written(id, status, Some(before))
                    .await;
            }
            // Its sender wrote it, or the person answered the page meanwhile.
            None => {}
        }
        if was_told && status == "Sent" {
            feed.notification_went_out_after_all(id).await;
        }
        not_taken
    }

    /// Writes `status` and `line` on the notification `id` while it is still "Sending", also when
    /// the database is away for a moment. The status it had; none when it had moved on, or could
    /// not be written: then it counts as cut off, and is sent again.
    async fn write_result(&self, id: Uuid, status: &str, line: &str) -> Option<String> {
        let mut waits = WAITS_FOR_THE_DATABASE.into_iter();
        loop {
            match record_timeline_send_result_from(&self.pool, id, status, line).await {
                Ok(before) => return before,
                Err(error) => match waits.next() {
                    Some(wait) => tokio::time::sleep(wait).outside().await,
                    None => {
                        tracing::error!(notification_id = %id, status, %error, "Could not write what became of a page's notification");
                        return None;
                    }
                },
            }
        }
    }

    /// Sends the notifications `due` of `page` again. How many of them went on their way, and how
    /// many are given up because the person no longer has the method they go to.
    ///
    /// # Errors
    ///
    /// The database's, when not all of them could be looked after: those stay as they are.
    pub(crate) async fn send_again(
        &self,
        page: &LoadedPageRow,
        message: &str,
        due: &[DueAgain],
    ) -> Result<(u64, u64), sqlx::Error> {
        let policy = self.rule_evaluation_policy().await?;
        let methods = self
            .load_user_methods(page.project_id, page.user_id, policy)
            .await?;
        let rules: Vec<Uuid> = due.iter().filter_map(|due| due.rule_id).collect();
        let push_levels: HashMap<Uuid, Option<String>> =
            sqlx::query_as::<_, (Uuid, Option<String>)>(
                r#"SELECT "_id", "pushNotificationLevel" FROM "UserNotificationRule"
               WHERE "_id" = ANY($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&rules)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect();
        let mut to_send = self.page_to_send(page, message, false).await?;
        let (mut again, mut given_up, mut failed) = (Vec::new(), 0, None);
        for due in due {
            let target = due.method.and_then(|(channel, id)| {
                methods
                    .usable
                    .iter()
                    .find(|method| method.channel == channel && method.method_id == id)
            });
            let taken = match target {
                Some(target) => self.take(due, target).await,
                None => self.give_up_on(due, METHOD_IS_GONE).await.map(|ended| {
                    given_up += u64::from(ended);
                    false
                }),
            };
            match (taken, target) {
                (Ok(true), Some(target)) => again.push(NotificationToSend {
                    id: due.id,
                    rule_id: due.rule_id,
                    target: target.clone(),
                    push_level: due
                        .rule_id
                        .and_then(|rule| push_levels.get(&rule).cloned().flatten()),
                    repeat_number: due.repeat_number,
                }),
                (Ok(_), _) => {}
                (Err(error), _) => {
                    failed = Some(error);
                    break;
                }
            }
        }
        to_send.told_before = due
            .iter()
            .filter(|due| Line::read(&due.line).waits())
            .map(|due| due.id)
            .collect();
        if let Some(feed) = &self.paging_feed {
            let observer = FeedOfSendResults {
                feed: feed.clone(),
                told_before: to_send.told_before.clone(),
            };
            to_send.channel_dispatcher = to_send
                .channel_dispatcher
                .with_send_result_observer(Arc::new(observer));
        }
        let sent = again.len() as u64;
        // Those that were taken go out whatever became of the others.
        self.send_each(to_send, again);
        match failed {
            Some(error) => Err(error),
            None => Ok((sent, given_up)),
        }
    }

    /// Takes a notification that is due again for this server alone: `false` when it moved on, or
    /// another server took it.
    async fn take(
        &self,
        due: &DueAgain,
        target: &DispatchTargetMethod,
    ) -> Result<bool, sqlx::Error> {
        let line = target
            .channel
            .sending_message(&target.destination, due.repeat_number);
        self.move_on(due, "Sending", &line).await
    }

    /// Ends a notification that is not sent again, `because`. Its line keeps what the last try
    /// came to. Whether it did: not when it moved on, or another server took it.
    pub(crate) async fn give_up_on(
        &self,
        due: &DueAgain,
        because: &str,
    ) -> Result<bool, sqlx::Error> {
        let line = line_given_up(&due.line, because);
        let ended = self.move_on(due, "Error", &line).await?;
        if let (true, Some(feed)) = (ended, &self.paging_feed) {
            // One that waited was told of when its first try failed.
            let waited = Line::read(&due.line).waits();
            let before = if waited { "Error" } else { "Sending" };
            feed.notification_status_written(due.id, "Error", Some(before))
                .await;
        }
        Ok(ended)
    }

    /// Writes `status` and `line` on a notification that nobody wrote since it was read.
    async fn move_on(&self, due: &DueAgain, status: &str, line: &str) -> Result<bool, sqlx::Error> {
        let written = sqlx::query(
            r#"UPDATE "UserOnCallLogTimeline"
               SET "status" = $3, "statusMessage" = $4, "version" = "version" + 1,
                   "updatedAt" = clock_timestamp()
               WHERE "_id" = $1 AND "status" = 'Sending' AND "updatedAt" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(due.id)
        .bind(due.written_at)
        .bind(status)
        .bind(fit(line, LONGEST_LINE))
        .execute(&self.pool)
        .await?;
        Ok(written.rows_affected() == 1)
    }
}
