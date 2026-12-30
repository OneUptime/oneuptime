//! Sends what stands for the SMS messages, or the calls, that were held for a person
//! ([`super::held`]), once they may get the next one: how many incidents and alerts paged them
//! meanwhile. Where all that was held is about one of them, its page itself goes out, which the
//! person can answer at once. The log says of each held page what became of it.

use super::delivery::{FirstLine, NotificationToSend};
use super::held::channel_of;
use super::waiting::{last_try, WAITS_FOR_THE_DATABASE};
use super::{DispatchTargetMethod, LiveNotificationDispatcher, LoadedPageRow};
use crate::on_their_way;
use crate::page_words::summary::SummaryWords;
use crate::policy_runs::execute_pending::PendingRecordKind;
use chrono::{DateTime, Duration, Utc};
use ou_i18n::ServerTranslator;
use ou_notifications::another_try::{AnotherTry, NotSent};
use ou_notifications::held_messages::{write_became, HeldBecame, LimitedChannel, HELD};
use ou_notifications::voice_sms::CallWords;
use ou_runtime::job_places::WaitsOutside;
use ou_workers::executors::owner_notifications::load_user_language;
use ou_workers::user_notifications::NotificationAbout;
use std::collections::HashSet;
use uuid::Uuid;

/// How long a page is held whose summary does not go out.
const TRIED_FOR: Duration = Duration::hours(24);

/// The shortest and the longest wait before one that nobody took is tried again. Pages that are
/// held meanwhile wait with it.
const WAITS: (Duration, Duration) = (Duration::minutes(1), Duration::minutes(5));

/// What is held for a person on one channel, and due.
#[derive(Debug, Clone, Copy)]
pub(crate) struct DueSummary {
    pub(crate) id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) user_id: Uuid,
    pub(crate) channel: LimitedChannel,
}

/// How a page stands whose summary is due.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    /// Its person can still answer it.
    Open,
    /// Its record is resolved, and nobody saw to it before.
    OverByItself,
    /// Somebody saw to it: the page was answered, or its record acknowledged or resolved.
    SeenTo,
}

/// A page that was held.
pub(crate) struct HeldPage {
    /// The notification of it that was held.
    pub(crate) id: Uuid,
    pub(crate) rule_id: Option<Uuid>,
    /// The number it was to go to. `None` once that is gone.
    pub(crate) method_id: Option<Uuid>,
    /// What its notification says, which begins with why it was held.
    pub(crate) line: String,
    pub(crate) held_at: DateTime<Utc>,
    pub(crate) page: LoadedPageRow,
    /// What it is about.
    pub(crate) record: (PendingRecordKind, Uuid),
    pub(crate) standing: Standing,
}

/// The pages that go to one number; to none where the person has none left.
type ToNumber = (Option<DispatchTargetMethod>, Vec<HeldPage>);

/// How long to wait before a summary is tried again that did not go out, whose first page was held
/// `since_first`, and its last one `since_last`. `None` when it is not.
fn wait_before(
    another_try: AnotherTry,
    since_first: Duration,
    since_last: Duration,
) -> Option<Duration> {
    if since_last >= TRIED_FOR {
        return None;
    }
    let (shortest, longest) = WAITS;
    match another_try {
        AnotherTry::Never => None,
        AnotherTry::Soon => Some((since_first / 4).clamp(shortest, longest)),
        // It may have arrived already.
        AnotherTry::Seldom => Some(since_first.max(shortest * 2)),
    }
}

/// The page that goes out itself in place of a summary of `pages`: they are all about one incident
/// or alert, and it is the newest of them that can still be answered.
fn page_in_place_of(pages: &[HeldPage]) -> Option<&HeldPage> {
    let are_about_one = pages.windows(2).all(|two| two[0].record == two[1].record);
    pages
        .iter()
        .rfind(|page| page.standing == Standing::Open)
        .filter(|_| are_about_one)
}

/// How many incidents, and how many alerts, `pages` are about.
fn count_records(pages: &[HeldPage]) -> (u32, u32) {
    let of = |is_wanted: fn(PendingRecordKind) -> bool| {
        let records: HashSet<Uuid> = pages
            .iter()
            .filter(|page| is_wanted(page.record.0))
            .map(|page| page.record.1)
            .collect();
        u32::try_from(records.len()).unwrap_or(u32::MAX)
    };
    (
        of(PendingRecordKind::is_about_incidents),
        of(|kind| !kind.is_about_incidents()),
    )
}

/// `pages` with what each says of itself.
fn lines_of(pages: &[HeldPage]) -> Vec<(Uuid, &str)> {
    pages
        .iter()
        .map(|page| (page.id, page.line.as_str()))
        .collect()
}

impl LiveNotificationDispatcher {
    /// Sends what stands for the `pages` of `summary`, the oldest first, and ends those that go to
    /// a number for which somebody saw to all of them. How long to wait before the next try, where
    /// some of it did not go out.
    ///
    /// # Errors
    ///
    /// The database's, once every number was tried: what did not go out stays held.
    pub(crate) async fn send_held(
        &self,
        summary: &DueSummary,
        pages: Vec<HeldPage>,
    ) -> Result<Option<Duration>, sqlx::Error> {
        if pages.is_empty() {
            return Ok(None);
        }
        let (mut next_try, mut failed) = (None, None);
        for (number, pages) in self.by_number(summary, pages).await? {
            let is_seen_to = pages.iter().all(|page| page.standing == Standing::SeenTo);
            let sent = match (&number, page_in_place_of(&pages)) {
                _ if is_seen_to => self
                    .end_held(summary, &lines_of(&pages))
                    .await
                    .map(|()| None),
                (Some(number), Some(page)) => self
                    .send_page_itself(summary, number, page, &pages)
                    .await
                    .map(|()| None),
                (number, _) => self.send_summary(summary, number.as_ref(), &pages).await,
            };
            match sent {
                Ok(wait) => next_try = [next_try, wait].into_iter().flatten().min(),
                Err(error) => failed = Some(error),
            }
        }
        failed.map_or(Ok(next_try), Err)
    }

    /// Ends `pages` of `summary`, each with its line, that nobody needs any more.
    ///
    /// # Errors
    ///
    /// The database's.
    pub(crate) async fn end_held(
        &self,
        summary: &DueSummary,
        pages: &[(Uuid, &str)],
    ) -> Result<(), sqlx::Error> {
        if !pages.is_empty() {
            self.write_what_became_of(summary, pages, HeldBecame::NotNeeded)
                .await?;
        }
        Ok(())
    }

    /// `pages` by the number that is told of them: the one each was held for, or, where the
    /// person removed it meanwhile, the first that they have.
    async fn by_number(
        &self,
        summary: &DueSummary,
        pages: Vec<HeldPage>,
    ) -> Result<Vec<ToNumber>, sqlx::Error> {
        let policy = self.rule_evaluation_policy().await?;
        let methods = self
            .load_user_methods(summary.project_id, summary.user_id, policy)
            .await?;
        let mut numbers = methods.usable;
        numbers.retain(|method| method.channel == channel_of(summary.channel));
        let id_of = |number: &Option<DispatchTargetMethod>| number.as_ref().map(|to| to.method_id);

        let mut by_number: Vec<ToNumber> = Vec::new();
        for page in pages {
            let own = numbers
                .iter()
                .find(|number| Some(number.method_id) == page.method_id);
            let number = own.or(numbers.first()).cloned();
            match by_number
                .iter_mut()
                .find(|(to, _)| id_of(to) == id_of(&number))
            {
                Some((_, pages)) => pages.push(page),
                None => by_number.push((number, vec![page])),
            }
        }
        Ok(by_number)
    }

    /// Sends `page` itself to `number`, in place of a summary of `pages`, which it is one of.
    async fn send_page_itself(
        &self,
        summary: &DueSummary,
        number: &DispatchTargetMethod,
        page: &HeldPage,
        pages: &[HeldPage],
    ) -> Result<(), sqlx::Error> {
        let untitled = format!("On-call {}", page.record.0.noun());
        let to_send = self.page_to_send(&page.page, &untitled, false).await?;
        let notification = NotificationToSend::new(page.rule_id, number, None, 0);
        // Both or neither: once it is written, the job that sends pages again looks after it.
        let mut tx = self.pool.begin().await?;
        FirstLine::of_notification(&notification)
            .write(&mut tx, &page.page)
            .await?;
        let became = HeldBecame::SentItself { at: Utc::now() };
        let ended = write_became(&mut tx, summary.channel, &lines_of(pages), became).await?;
        if ended.is_empty() {
            return Ok(());
        }
        tx.commit().await?;
        self.send_behind(to_send, vec![notification]).await;
        Ok(())
    }

    /// Sends one message that stands for `pages` to `number`, or by email to a person who has
    /// none. How long to wait before the next try, when it did not go out.
    async fn send_summary(
        &self,
        summary: &DueSummary,
        number: Option<&DispatchTargetMethod>,
        pages: &[HeldPage],
    ) -> Result<Option<Duration>, sqlx::Error> {
        let (Some(first), Some(newest)) = (pages.first(), pages.last()) else {
            return Ok(None);
        };
        let lines = lines_of(pages);
        let ids: Vec<Uuid> = lines.iter().map(|(id, _)| *id).collect();
        // What is reported of the message later is so of all these.
        sqlx::query(
            r#"UPDATE public."ou_held_notifications" SET "sent_with" = $1
               WHERE "notification_id" = ANY($2)"#,
        )
        .bind(newest.id)
        .bind(&ids)
        .execute(&self.pool)
        .await?;

        let told = (count_records(pages), Utc::now() - first.held_at);
        let sent = self
            .deliver_summary(summary, number, newest.id, told)
            .await?;
        let (now, count) = (Utc::now(), pages.len());
        let next_try = match &sent {
            Ok(_) => None,
            Err(not_sent) => wait_before(
                not_sent.another_try,
                now - first.held_at,
                now - newest.held_at,
            ),
        };
        let why = sent.as_ref().err().map(last_try).unwrap_or_default();
        let became = match (&sent, next_try) {
            (Ok(_), _) if number.is_some() => HeldBecame::SentInSummary {
                at: now,
                pages: count,
            },
            (Ok(_), _) => HeldBecame::SentByEmail {
                at: now,
                pages: count,
            },
            (Err(_), Some(wait)) => HeldBecame::NotSentYet {
                due: now + wait,
                why: &why,
            },
            (Err(_), None) => HeldBecame::NotDelivered(&why),
        };
        let written = self.write_what_became_of(summary, &lines, became).await?;
        if sent.is_err() {
            // Nobody waits for people who were not told, also while it is tried again.
            let written: HashSet<Uuid> = written.into_iter().collect();
            let pages = pages.iter().filter(|page| written.contains(&page.id));
            self.look_at_levels_of(pages.map(|page| &page.page));
        }
        Ok(next_try)
    }

    /// Hands the message over that tells of so many incidents and alerts, the first of them so
    /// long ago. It is logged with the notification `logged_with`.
    async fn deliver_summary(
        &self,
        summary: &DueSummary,
        number: Option<&DispatchTargetMethod>,
        logged_with: Uuid,
        ((incidents, alerts), since_first): ((u32, u32), Duration),
    ) -> Result<Result<String, NotSent>, sqlx::Error> {
        let project: Option<String> =
            sqlx::query_scalar(r#"SELECT "name" FROM "Project" WHERE "_id" = $1"#)
                .bind(summary.project_id)
                .fetch_optional(&self.pool)
                .await?;
        let language = load_user_language(&self.pool, summary.user_id).await;
        let seconds = since_first.num_seconds();
        let words = SummaryWords {
            translator: ServerTranslator::for_reader(language.as_deref()),
            project: project.as_deref().unwrap_or_default(),
            incidents,
            alerts,
            minutes: u32::try_from(seconds.max(0))
                .unwrap_or(u32::MAX)
                .div_ceil(60)
                .max(2),
        };
        let about = NotificationAbout {
            project_id: Some(summary.project_id),
            user_id: Some(summary.user_id),
            user_on_call_log_timeline_id: Some(logged_with),
            ..NotificationAbout::default()
        };
        let link = format!(
            "{}/dashboard/{}/user-settings/on-call-logs",
            self.public_base_url.trim_end_matches('/'),
            summary.project_id
        );
        let dispatcher = self.build_channel_dispatcher();
        let Some(number) = number else {
            let address: Option<String> = sqlx::query_scalar(
                r#"SELECT "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(summary.user_id)
            .fetch_optional(&self.pool)
            .await?;
            let Some(address) = address else {
                return Ok(Err(NotSent::for_good(
                    "This person has no account any more.",
                )));
            };
            let email = words.email(&link);
            let out = dispatcher.send_email(&address, email, &about, None).await;
            return Ok(out.result());
        };
        let out = match summary.channel {
            LimitedChannel::Sms => {
                let text = words.text_message(&self.create_short_link(&link).await);
                dispatcher
                    .send_sms(&number.destination, &text, &about)
                    .await
            }
            LimitedChannel::Call => {
                let call = CallWords {
                    language: words.translator.language(),
                    write: &|translator, _| {
                        SummaryWords {
                            translator,
                            ..words
                        }
                        .call()
                    },
                };
                dispatcher
                    .make_call_in_their_language(&number.destination, &call, &about)
                    .await
            }
        };
        Ok(out.result())
    }

    /// Writes what `became` of `pages`, also when the database is away for a moment, and tells
    /// the feeds of their records where that is news. Those that were still held.
    async fn write_what_became_of(
        &self,
        summary: &DueSummary,
        pages: &[(Uuid, &str)],
        became: HeldBecame<'_>,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let mut waits = WAITS_FOR_THE_DATABASE.into_iter();
        let written = loop {
            match self.write_became_once(summary, pages, became).await {
                Ok(written) => break written,
                Err(error) => match waits.next() {
                    Some(wait) => tokio::time::sleep(wait).outside().await,
                    None => return Err(error),
                },
            }
        };
        let feed = self.paging_feed.clone().filter(|_| !written.is_empty());
        if let (Some(feed), false) = (feed, became.status() == HELD) {
            // There may be thousands, and nobody's page waits for what is said of these.
            let (told, status) = (written.clone(), became.status());
            on_their_way::after_pages(async move {
                for id in told {
                    feed.notification_status_written(id, status, Some(HELD))
                        .await;
                }
            });
        }
        Ok(written)
    }

    async fn write_became_once(
        &self,
        summary: &DueSummary,
        pages: &[(Uuid, &str)],
        became: HeldBecame<'_>,
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let written = write_became(&mut tx, summary.channel, pages, became).await?;
        if matches!(became, HeldBecame::SentInSummary { .. }) {
            // It counts as one message of its channel.
            sqlx::query(
                r#"UPDATE public."ou_page_summaries" SET "sent_at" = clock_timestamp()
                   WHERE "id" = $1"#,
            )
            .bind(summary.id)
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60;

    /// The wait after a try, in minutes, of a summary whose first and last page were held so many
    /// minutes ago.
    fn wait(another_try: AnotherTry, first: i64, last: i64) -> Option<i64> {
        let [first, last] = [first, last].map(Duration::minutes);
        wait_before(another_try, first, last).map(|wait| wait.num_minutes())
    }

    #[test]
    fn a_summary_that_nobody_took_is_tried_less_and_less_often() {
        let after = |minutes| wait(AnotherTry::Soon, minutes, minutes);
        assert_eq!(after(2), Some(1));
        assert_eq!(after(12), Some(3));
        assert_eq!(after(300), Some(5));
        assert_eq!(after(DAY), None);
    }

    #[test]
    fn one_that_may_have_arrived_waits_as_long_as_it_did_so_far() {
        let after = |minutes| wait(AnotherTry::Seldom, minutes, minutes);
        assert_eq!(after(1), Some(2));
        assert_eq!(after(40), Some(40));
        assert_eq!(after(DAY), None);
    }

    #[test]
    fn each_of_its_pages_is_tried_for_a_day() {
        assert_eq!(wait(AnotherTry::Soon, DAY + 5, 5), Some(5));
        assert_eq!(wait(AnotherTry::Soon, DAY + 5, DAY), None);
    }

    #[test]
    fn one_that_was_refused_is_not_tried_again() {
        assert_eq!(wait(AnotherTry::Never, 0, 0), None);
    }
}
