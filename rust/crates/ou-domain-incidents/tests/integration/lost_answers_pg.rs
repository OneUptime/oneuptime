//! Paging when PostgreSQL's machine is gone without closing its connections (#17633): what a job
//! asked over them last may have been done all the same, and nobody hears of it. The job goes on
//! at its next runs, and everybody is paged, soon and once, whichever of its answers was lost.
//!
//! The connections are broken off here: the job hears that at once, and a silence only when the
//! server's limit for an answer is over. It knows as little of what was done.

use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB};
use chrono::Utc;
use futures::future::try_join_all;
use ou_domain_incidents::on_their_way;
use ou_testkit::SilentRelay;
use sqlx::postgres::PgPoolOptions;
use uuid::Uuid;

/// How many worlds, each with a database of its own, share the messages of a test.
const WORLDS: usize = 8;

/// The minutes after which the job runs again: everybody is paged by then.
const NEXT_RUNS: [i64; 2] = [8, 10];

/// The minutes after which it runs later: nobody is paged again.
const LATER_RUNS: [i64; 2] = [18, 44];

/// An incident that has just paged Ada, in a world that asks its database through a relay. The
/// job that is to page the next runs from there, once for each answer that is lost.
struct AdaPaged {
    w: OnCallWorld,
    relay: SilentRelay,
    incident: Uuid,
}

impl AdaPaged {
    async fn before(job: Job) -> TestResult<Option<Self>> {
        let Some(db) = ou_db_pg::testing::fresh_database().await? else {
            return Ok(None);
        };
        // Only the mail service asks directly: an email that the database stops is not sent
        // again yet (#17752).
        let mails = PgPoolOptions::new()
            .max_connections(2)
            .connect(db.url())
            .await?;
        let relay = SilentRelay::start(db.url()).await?;
        let pool = PgPoolOptions::new()
            .max_connections(10)
            .connect(relay.url())
            .await?;
        let w = OnCallWorld::on(db, pool.clone(), pool, mails).await?;
        let levels: &[(&[_], _)] = match job {
            Job::NextLevel => &[(&[ADA], 5), (&[BOB], 5)],
            Job::LaterNotification => {
                w.notify(ADA, 5).await?;
                &[(&[ADA], 60)]
            }
        };
        let policy = w.policy("Payments", levels).await?;
        let incident = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        w.wait_for_people(Kind::Incident, incident, 1).await?;
        w.settle().await;
        w.keep_pages().await?;
        Ok(Some(Self { w, relay, incident }))
    }
}

/// The job whose answer is lost.
#[derive(Debug, Clone, Copy)]
enum Job {
    /// The one that pages the next level, five minutes after the first.
    NextLevel,
    /// The one that notifies the same person again, five minutes after the first time.
    LaterNotification,
}

/// What became of the pages when one of a job's answers was lost.
struct Paged {
    /// Whether the job sent the message whose answer was to be lost, and how it ended.
    was_lost: bool,
    ended: String,
    /// Whom it paged after its next runs, and after all of them.
    soon: Vec<String>,
    in_the_end: Vec<String>,
}

impl Job {
    async fn run(self, w: &OnCallWorld, minutes: i64) -> TestResult {
        let at = Utc::now() + chrono::Duration::minutes(minutes);
        let ran = match self {
            Self::NextLevel => w.run_job_whatever_is_under_way(at, &|| false).await,
            Self::LaterNotification => w.start_person_page_job(minutes).await,
        };
        on_their_way::finish().await;
        ran
    }

    /// Runs the job, and after it the one that looks after everybody's pages, as it runs every
    /// minute too: it starts a page that was written and could not be started.
    async fn go_on(self, w: &OnCallWorld, minutes: i64) -> TestResult {
        self.run(w, minutes).await?;
        if matches!(self, Self::NextLevel) {
            w.person_page_job(minutes).await?;
        }
        Ok(())
    }

    fn pages(self) -> [&'static str; 2] {
        match self {
            Self::NextLevel => ["Ada", "Bob"],
            Self::LaterNotification => ["Ada", "Ada"],
        }
    }

    /// Loses the answer to the `message`th message of the job that is to page the next.
    async fn without_the_answer(self, ada_paged: &AdaPaged, message: u64) -> TestResult<Paged> {
        let AdaPaged { w, relay, incident } = ada_paged;
        w.pages_again().await?;
        relay.lose_the_answer_after(message);
        let ended = format!("{:?}", self.run(w, 6).await);
        let was_lost = relay.stop_losing().await;
        for minutes in NEXT_RUNS {
            self.go_on(w, minutes).await?;
        }
        let soon = w.people_notified(Kind::Incident, *incident).await?;
        for minutes in LATER_RUNS {
            self.go_on(w, minutes).await?;
        }
        Ok(Paged {
            was_lost,
            ended,
            soon,
            in_the_end: w.people_notified(Kind::Incident, *incident).await?,
        })
    }
}

/// Loses the answer to every second message of `job`, the `first` one first, until the job is
/// over before it. Two tests share the messages: a test is stopped after five minutes.
async fn everybody_is_paged_once(job: Job, first: u64) -> TestResult {
    let worlds = (first..).step_by(2).take(WORLDS).map(|first| async move {
        let mut paged = Vec::new();
        let Some(ada_paged) = AdaPaged::before(job).await? else {
            return Ok((paged, None));
        };
        for message in (first..).step_by(2 * WORLDS) {
            let test = job.without_the_answer(&ada_paged, message).await?;
            let was_lost = test.was_lost;
            paged.push((message, test));
            if !was_lost {
                break;
            }
        }
        // A world that is through waits for the others. Its end deletes its database, which holds
        // them all up, and PostgreSQL waits with that for their connections that just begin.
        TestResult::Ok((paged, Some(ada_paged)))
    });
    let worlds = try_join_all(worlds).await?;
    let paged: Vec<_> = worlds.iter().flat_map(|(paged, _)| paged).collect();
    let wrong: Vec<String> = (paged.iter())
        .filter(|(_, test)| test.soon != job.pages() || test.in_the_end != job.pages())
        .map(|(message, test)| {
            format!(
                "Without the answer to message {message} the job ended with {} and paged {:?} soon, {:?} in the end",
                test.ended, test.soon, test.in_the_end
            )
        })
        .collect();
    assert!(wrong.is_empty(), "{wrong:#?}");
    let lost = paged.iter().filter(|(_, test)| test.was_lost).count();
    assert!(paged.is_empty() || lost > 4 * WORLDS, "{lost}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_level_is_paged_once_whichever_odd_answer_is_lost() -> TestResult {
    everybody_is_paged_once(Job::NextLevel, 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_level_is_paged_once_whichever_even_answer_is_lost() -> TestResult {
    everybody_is_paged_once(Job::NextLevel, 2).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_later_notification_is_sent_once_whichever_odd_answer_is_lost() -> TestResult {
    everybody_is_paged_once(Job::LaterNotification, 1).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_later_notification_is_sent_once_whichever_even_answer_is_lost() -> TestResult {
    everybody_is_paged_once(Job::LaterNotification, 2).await
}
