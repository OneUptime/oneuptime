//! One turn of a sending: who is told next, how many at once, and when it ends. How far it has
//! come is written down while it goes on, so that a run which is cut off leaves nobody out, and
//! hardly anybody is told twice.

use super::delivery::{PageMessage, Sender, Told};
use super::delivery_record::{Channel, Outcome};
use super::pages::{PageSend, PreparedPage, PreparedSend};
use super::sending::{Held, MessageTo, News, Place, Progress};
use super::{LoadedStatusPage, LoadedSubscriber};
use futures::future::{BoxFuture, Fuse, FusedFuture, FutureExt};
use futures::stream::{FuturesUnordered, StreamExt};
use ou_runtime::job_failures::one_failed;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// How often a turn says that it still has the sending when it has nothing to write down.
const RENEWED_EVERY: Duration = Duration::from_secs(30);

/// Why a turn ended.
#[derive(Debug)]
pub(super) enum Ended {
    /// Everybody had their turn.
    Through,
    /// Its time was up. The messages that had begun have ended.
    Paused,
    /// The subscribers of some page could not be read. All others had their turn.
    Unread(sqlx::Error),
    /// The sending is not this turn's any more.
    Lost,
}

/// What a turn sends with.
pub(super) struct Turn<'a> {
    pub(super) pool: &'a PgPool,
    pub(super) held: Held,
    pub(super) sender: Sender<'a>,
    /// How often it writes down how far it has come.
    pub(super) keeps_every: Duration,
}

/// A page whose subscribers are told.
struct Page<'a> {
    page: &'a LoadedStatusPage,
    send: &'a PageSend,
    message: PageMessage<'a>,
}

/// Which subscribers of a page are read next.
#[derive(Debug)]
enum Next {
    /// Those an earlier round did not reach, after this one.
    Missed(Option<Uuid>),
    /// Those whose messages had not ended when the turn before was cut off.
    Open(Vec<Uuid>),
    /// The others, after this one.
    Rest(Option<Uuid>),
}

/// What a turn does next.
enum Step<'t> {
    Tell(Box<One<'t>>),
    /// Every subscriber of the page up to this one had their turn.
    Past(&'t Page<'t>, Uuid),
    /// Every subscriber of the page had.
    End(&'t Page<'t>),
}

/// The turn of one subscriber.
struct One<'t> {
    page: &'t Page<'t>,
    subscriber: LoadedSubscriber,
    /// An earlier round did not reach them.
    is_missed: bool,
}

/// What was read of a page.
#[derive(Default)]
struct Read<'t> {
    steps: Vec<Step<'t>>,
    /// The messages of an earlier round that nobody is to be sent any more.
    not_missing: Vec<(Uuid, Channel)>,
    /// Those of the open ones who are not to be told any more.
    not_open: Vec<Uuid>,
    next: Option<Next>,
}

/// How well what a turn did is written down.
struct Kept {
    at: Instant,
    has_news: bool,
    /// It could not be written the last time. Nobody else is told before it is.
    is_behind: bool,
}

/// The messages that were written down as failed or as not missing, and whether they were.
type Written = (BTreeMap<MessageTo, bool>, Result<bool, sqlx::Error>);

impl<'a> Turn<'a> {
    /// Tells the subscribers of `prepared` who had no turn yet, as long as another message
    /// `may_begin`.
    pub(super) async fn tell(
        &self,
        prepared: &'a PreparedSend,
        news: &mut News,
        may_begin: &(dyn Fn() -> bool + Send + Sync),
    ) -> Ended {
        let mut pages = Vec::new();
        for PreparedPage { page, send } in &prepared.pages {
            let Ok(send) = send else {
                continue;
            };
            let place = news.progress.entry(page.id).or_default();
            place
                .told
                .go_on_to(&page.dashboard_name, send.mail_server_problem());
            if !self.stages(place).is_empty() {
                let message = self.sender.message(page, send);
                pages.push(Page {
                    page,
                    send,
                    message,
                });
            }
        }
        let is_ready = async {
            self.order(&mut pages).await?;
            self.recall(prepared, &news.progress).await
        };
        match is_ready.await {
            Ok(()) => self.tell_pages(&pages, news, may_begin).await,
            Err(error) => Ended::Unread(error),
        }
    }

    /// Whom this round tells on a page, one after the other: nobody on one that is through.
    fn stages(&self, place: &Place) -> Vec<Next> {
        let mut stages = Vec::new();
        if self.held.round > 1 && place.told.has_failures() {
            stages.push(Next::Missed(None));
        }
        if !place.open.is_empty() {
            stages.push(Next::Open(place.open.iter().copied().collect()));
        }
        if !place.is_at_the_end {
            stages.push(Next::Rest(place.after));
        }
        stages
    }

    /// Puts the pages with the fewest subscribers first, so that a large one holds up no other.
    /// Where every address is told once, they stay in the order of the record: it says that the
    /// message of the first page is the one people got.
    async fn order(&self, pages: &mut [Page<'_>]) -> Result<(), sqlx::Error> {
        if pages.len() < 2 || self.sender.tells_each_address_once() {
            return Ok(());
        }
        let ids: Vec<Uuid> = pages.iter().map(|page| page.page.id).collect();
        let subscribers: Vec<(Uuid, i64)> = sqlx::query_as(
            r#"SELECT "statusPageId", COUNT(*) FROM "StatusPageSubscriber"
               WHERE "statusPageId" = ANY($1::uuid[]) AND "deletedAt" IS NULL
               GROUP BY "statusPageId""#,
        )
        .bind(ids)
        .fetch_all(self.pool)
        .await?;
        let subscribers: HashMap<Uuid, i64> = subscribers.into_iter().collect();
        pages.sort_by_key(|page| subscribers.get(&page.page.id).copied());
        Ok(())
    }

    /// Learns whom the turns before this one told, where every address is told once.
    async fn recall(&self, prepared: &PreparedSend, told: &Progress) -> Result<(), sqlx::Error> {
        if prepared.pages.len() < 2 || !self.sender.tells_each_address_once() {
            return Ok(());
        }
        for PreparedPage { page, send } in &prepared.pages {
            let (Ok(send), Some(place)) = (send, told.get(&page.id)) else {
                continue;
            };
            if place.after.is_none() {
                continue;
            }
            let missed = self.held.missed_on(self.pool, page.id).await?;
            let mut after = None;
            while after < place.after {
                let (subscribers, next) = self.sender.subscribers_after(page, send, after).await?;
                for subscriber in subscribers {
                    let id = subscriber.id;
                    if Some(id) <= place.after && !place.open.contains(&id) {
                        let is_told = |on: &Channel| !missed.contains(&(id, *on));
                        self.sender.remember(&subscriber, is_told);
                    }
                }
                if next.is_none() {
                    break;
                }
                after = next;
            }
        }
        Ok(())
    }

    /// Reads, tells and writes down at the same time: no message waits for the database.
    async fn tell_pages(
        &self,
        pages: &[Page<'_>],
        news: &mut News,
        may_begin: &(dyn Fn() -> bool + Send + Sync),
    ) -> Ended {
        let places = self.sender.concurrency;
        let mut to_read: VecDeque<(&Page<'_>, Next)> = VecDeque::new();
        for page in pages {
            let place = news.progress.entry(page.page.id).or_default();
            to_read.extend(self.stages(place).into_iter().map(|next| (page, next)));
        }
        let mut steps: VecDeque<Step<'_>> = VecDeque::new();
        let mut told_page = None;
        let mut telling = FuturesUnordered::new();
        let mut reading: Fuse<BoxFuture<'_, _>> = Fuse::terminated();
        let mut keeping: Fuse<BoxFuture<'_, Written>> = Fuse::terminated();
        let mut kept = Kept {
            at: Instant::now(),
            has_news: false,
            is_behind: false,
        };
        let mut unread = None;
        loop {
            let can_begin = may_begin() && !kept.is_behind;
            while let Some(step) = steps.pop_front() {
                match step {
                    Step::Past(page, last) => {
                        let place = news.progress.entry(page.page.id).or_default();
                        place.after = place.after.max(Some(last));
                    }
                    Step::End(page) => {
                        news.progress.entry(page.page.id).or_default().is_at_the_end = true;
                    }
                    Step::Tell(one) => {
                        let page = Some(one.page.page.id);
                        // The next page may reach an address that this one does not.
                        let is_after_this_page = self.sender.tells_each_address_once()
                            && page != told_page
                            && !telling.is_empty();
                        if !can_begin || telling.len() >= places || is_after_this_page {
                            steps.push_front(Step::Tell(one));
                            break;
                        }
                        told_page = page;
                        news.begin(&one);
                        telling.push(self.tell_one(one));
                    }
                }
            }
            if can_begin && reading.is_terminated() && steps.len() < places {
                if let Some((page, next)) = to_read.pop_front() {
                    reading = self.read(page, next).boxed().fuse();
                }
            }
            if keeping.is_terminated() && kept.is_to_be_renewed(self.keeps_every) {
                kept.at = Instant::now();
                kept.has_news = false;
                keeping = self.write_down(news.clone()).boxed().fuse();
            }
            if telling.is_empty() && keeping.is_terminated() {
                if steps.is_empty() && to_read.is_empty() && reading.is_terminated() {
                    return unread.map_or(Ended::Through, Ended::Unread);
                }
                if !may_begin() {
                    return Ended::Paused;
                }
            }
            tokio::select! {
                Some((one, told)) = telling.next(), if !telling.is_empty() => {
                    news.end(&one, told);
                    kept.has_news = true;
                }
                (page, read) = &mut reading, if !reading.is_terminated() => match read {
                    Ok(read) => {
                        kept.has_news |= news.strike_out(page, &read);
                        steps.extend(read.steps);
                        if let Some(next) = read.next {
                            to_read.push_front((page, next));
                        }
                    }
                    Err(error) => {
                        tracing::error!(
                            status_page_id = %page.page.id,
                            %error,
                            "The subscribers of a status page could not be read"
                        ); one_failed("status pages", &error);
                        to_read.retain(|(other, _)| other.page.id != page.page.id);
                        unread.get_or_insert(error);
                    }
                },
                (written, is_kept) = &mut keeping, if !keeping.is_terminated() => match is_kept {
                    Ok(true) => {
                        kept.is_behind = false;
                        news.missed.retain(|message, _| !written.contains_key(message));
                    }
                    Ok(false) => return Ended::Lost,
                    Err(error) => {
                        tracing::error!(
                            %error,
                            "How far a notification to subscribers has come could not be written down"
                        ); one_failed("notifications to subscribers", &error);
                        kept.is_behind = true;
                        kept.has_news = true;
                    }
                },
                () = tokio::time::sleep(self.keeps_every) => {}
            }
        }
    }

    async fn tell_one<'t>(&self, one: Box<One<'t>>) -> (Box<One<'t>>, Told) {
        let told = self.sender.tell(&one.page.message, &one.subscriber).await;
        (one, told)
    }

    async fn write_down(&self, news: News) -> Written {
        let is_kept = self.held.keep(self.pool, &news).await;
        (news.missed, is_kept)
    }

    async fn read<'t>(
        &self,
        page: &'t Page<'t>,
        next: Next,
    ) -> (&'t Page<'t>, Result<Read<'t>, sqlx::Error>) {
        let read = match next {
            Next::Missed(after) => self.read_missed(page, after).await,
            Next::Open(ids) => self.read_open(page, &ids).await,
            Next::Rest(after) => self.read_rest(page, after).await,
        };
        (page, read)
    }

    async fn read_missed<'t>(
        &self,
        page: &'t Page<'t>,
        after: Option<Uuid>,
    ) -> Result<Read<'t>, sqlx::Error> {
        let missed = (self.held)
            .missed_before(self.pool, page.page.id, after)
            .await?;
        let Some((last, _)) = missed.last() else {
            return Ok(Read::default());
        };
        let mut read = Read {
            next: Some(Next::Missed(Some(*last))),
            ..Read::default()
        };
        let ids: Vec<Uuid> = missed.iter().map(|(id, _)| *id).collect();
        let subscribers = (self.sender)
            .subscribers_of(page.page, page.send, &ids)
            .await?;
        let mut subscribers: HashMap<Uuid, LoadedSubscriber> = subscribers
            .into_iter()
            .map(|subscriber| (subscriber.id, subscriber))
            .collect();
        for (id, channels) in missed {
            let subscriber = subscribers.remove(&id);
            let subscriber = subscriber.map(|subscriber| subscriber.only_on(&channels));
            let gave = |channel: &Channel| {
                let subscriber = subscriber.as_ref();
                subscriber.is_some_and(|subscriber| subscriber.gave(*channel))
            };
            let gone = channels.iter().filter(|channel| !gave(channel));
            read.not_missing.extend(gone.map(|channel| (id, *channel)));
            read.steps.extend(subscriber.map(|subscriber| {
                Step::Tell(Box::new(One {
                    page,
                    subscriber,
                    is_missed: true,
                }))
            }));
        }
        Ok(read)
    }

    async fn read_open<'t>(
        &self,
        page: &'t Page<'t>,
        ids: &[Uuid],
    ) -> Result<Read<'t>, sqlx::Error> {
        let subscribers = (self.sender)
            .subscribers_of(page.page, page.send, ids)
            .await?;
        let found: HashSet<Uuid> = subscribers.iter().map(|subscriber| subscriber.id).collect();
        let gone = ids.iter().copied().filter(|id| !found.contains(id));
        Ok(Read {
            not_open: gone.collect(),
            steps: tell_each(page, subscribers).collect(),
            ..Read::default()
        })
    }

    async fn read_rest<'t>(
        &self,
        page: &'t Page<'t>,
        after: Option<Uuid>,
    ) -> Result<Read<'t>, sqlx::Error> {
        let (subscribers, next) = (self.sender)
            .subscribers_after(page.page, page.send, after)
            .await?;
        let then = next.map_or(Step::End(page), |last| Step::Past(page, last));
        Ok(Read {
            steps: tell_each(page, subscribers).chain([then]).collect(),
            next: next.map(|last| Next::Rest(Some(last))),
            ..Read::default()
        })
    }
}

fn tell_each<'t>(
    page: &'t Page<'t>,
    subscribers: Vec<LoadedSubscriber>,
) -> impl Iterator<Item = Step<'t>> {
    subscribers.into_iter().map(move |subscriber| {
        Step::Tell(Box::new(One {
            page,
            subscriber,
            is_missed: false,
        }))
    })
}

impl Kept {
    fn is_to_be_renewed(&self, keeps_every: Duration) -> bool {
        let every = if self.has_news {
            keeps_every
        } else {
            RENEWED_EVERY
        };
        self.at.elapsed() >= every
    }
}

impl News {
    /// The turn of a subscriber begins.
    fn begin(&mut self, one: &One<'_>) {
        // Those that an earlier round did not reach are kept apart until they had their turn.
        if one.is_missed {
            return;
        }
        let place = self.progress.entry(one.page.page.id).or_default();
        place.open.insert(one.subscriber.id);
        place.after = place.after.max(Some(one.subscriber.id));
    }

    /// It has ended.
    fn end(&mut self, one: &One<'_>, told: Told) {
        let (page, subscriber) = (one.page.page.id, one.subscriber.id);
        let place = self.progress.entry(page).or_default();
        place.open.remove(&subscriber);
        if let Some(subject) = &told.subject {
            place.told.note_subject(subject);
        }
        for (channel, outcome) in told.outcomes {
            if one.is_missed {
                place.told.forget_failure(channel);
            }
            place.told.count(channel, outcome);
            let has_failed = outcome == Outcome::Failed;
            if has_failed || one.is_missed {
                self.missed.insert((page, subscriber, channel), has_failed);
            }
        }
        self.has_come_on = true;
    }

    /// Forgets those of `page` who are not to be told any more. Whether there were any.
    fn strike_out(&mut self, page: &Page<'_>, read: &Read<'_>) -> bool {
        let id = page.page.id;
        let place = self.progress.entry(id).or_default();
        for (subscriber, channel) in &read.not_missing {
            place.told.forget_failure(*channel);
            self.missed.insert((id, *subscriber, *channel), false);
        }
        for subscriber in &read.not_open {
            place.open.remove(subscriber);
        }
        !read.not_missing.is_empty() || !read.not_open.is_empty()
    }
}
