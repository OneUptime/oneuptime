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

/// To which of a job's messages to PostgreSQL the answer is lost: one test each. The job is over
/// before the last of them.
const MESSAGES: u64 = 128;

/// How many of those tests run at a time, each on a database of its own.
const AT_A_TIME: u64 = 8;

/// The minutes after which the job runs again: everybody is paged by then.
const NEXT_RUNS: [i64; 2] = [8, 10];

/// The minutes after which it runs later: nobody is paged again.
const LATER_RUNS: [i64; 4] = [13, 18, 27, 44];

/// A world that asks its database through a relay.
async fn world_behind_a_relay() -> TestResult<Option<(OnCallWorld, SilentRelay)>> {
    let Some(db) = ou_db_pg::testing::fresh_database().await? else {
        return Ok(None);
    };
    let relay = SilentRelay::start(db.url()).await?;
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(relay.url())
        .await?;
    Ok(Some((
        OnCallWorld::on(db, pool.clone(), pool).await?,
        relay,
    )))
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
#[derive(Debug)]
struct Paged {
    /// The answer to which of its messages, and whether it sent so many.
    message: u64,
    was_lost: bool,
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

    fn pages(self) -> [&'static str; 2] {
        match self {
            Self::NextLevel => ["Ada", "Bob"],
            Self::LaterNotification => ["Ada", "Ada"],
        }
    }

    /// Opens an incident that pages Ada, and loses the answer to the `message`th message of the
    /// job that is to page the next.
    async fn without_the_answer(
        self,
        w: &OnCallWorld,
        relay: &SilentRelay,
        message: u64,
    ) -> TestResult<Paged> {
        let levels: &[(&[_], _)] = match self {
            Self::NextLevel => &[(&[ADA], 5), (&[BOB], 5)],
            Self::LaterNotification => &[(&[ADA], 60)],
        };
        let policy = w.policy("Payments", levels).await?;
        let incident = w
            .open(Kind::Incident, Severity::Critical, &[policy])
            .await?;
        w.wait_for_people(Kind::Incident, incident, 1).await?;
        w.settle().await;

        relay.lose_the_answer_after(message);
        let ran = self.run(w, 6).await;
        let was_lost = relay.messages_left() == 0;
        relay.lose_the_answer_after(0);
        tracing::info!("Without the answer to message {message} the job ended with {ran:?}");
        for minutes in NEXT_RUNS {
            self.run(w, minutes).await?;
        }
        let soon = w.people_notified(Kind::Incident, incident).await?;
        for minutes in LATER_RUNS {
            self.run(w, minutes).await?;
        }
        Ok(Paged {
            message,
            was_lost,
            soon,
            in_the_end: w.people_notified(Kind::Incident, incident).await?,
        })
    }
}

/// Runs `job` once for each message whose answer may be lost.
async fn everybody_is_paged_once(job: Job) -> TestResult {
    ou_testkit::trace_everything();
    let tests = (0..AT_A_TIME).map(|first| async move {
        let mut paged = Vec::new();
        let Some((w, relay)) = world_behind_a_relay().await? else {
            return Ok(paged);
        };
        if matches!(job, Job::LaterNotification) {
            w.notify(ADA, 5).await?;
        }
        for message in (first + 1..=MESSAGES).step_by(AT_A_TIME as usize) {
            paged.push(job.without_the_answer(&w, &relay, message).await?);
        }
        TestResult::Ok(paged)
    });
    let paged = try_join_all(tests).await?.into_iter().flatten();
    let (last, all): (Vec<Paged>, Vec<Paged>) = paged.partition(|test| test.message == MESSAGES);
    assert!(last.iter().all(|test| !test.was_lost), "{last:?}");
    let (soon_and_once, wrong): (Vec<Paged>, Vec<Paged>) = all
        .into_iter()
        .partition(|test| test.soon == job.pages() && test.in_the_end == job.pages());
    assert!(wrong.is_empty(), "{wrong:#?}");
    tracing::info!("Everybody was paged once: {soon_and_once:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_level_is_paged_once_whichever_answer_is_lost() -> TestResult {
    everybody_is_paged_once(Job::NextLevel).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_later_notification_is_sent_once_whichever_answer_is_lost() -> TestResult {
    everybody_is_paged_once(Job::LaterNotification).await
}
