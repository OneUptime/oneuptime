//! Paging when PostgreSQL's machine is gone without closing its connections (#17633): what is
//! asked over them is never answered, and may have been done all the same. The job that asked
//! fails and goes on at its next runs, and everybody is paged, soon and once, wherever in the job
//! the silence began.

use crate::on_call_world::{Kind, OnCallWorld, Severity, TestResult, ADA, BOB};
use chrono::Utc;
use futures::future::try_join_all;
use ou_domain_incidents::on_their_way;
use ou_testkit::SilentRelay;
use sqlx::postgres::PgPoolOptions;
use std::time::Duration;

/// How long a statement has for its answer.
const LIMIT: Duration = Duration::from_millis(500);

/// After how many of a job's messages to PostgreSQL the silence begins: one test each. The job is
/// over before the last of them.
const MESSAGES: u64 = 96;

/// How many of those tests run at a time, each on a database of its own.
const AT_A_TIME: u64 = 16;

/// The minutes after which the job runs again, once PostgreSQL answers: everybody is paged by
/// then.
const NEXT_RUNS: [i64; 2] = [8, 10];

/// The minutes after which it runs later: nobody is paged again.
const LATER_RUNS: [i64; 4] = [13, 18, 27, 44];

/// A world that asks its database through a relay, and has to be answered within [`LIMIT`].
async fn world_behind_a_relay() -> TestResult<Option<(OnCallWorld, SilentRelay)>> {
    let Some(db) = ou_db_pg::testing::fresh_database().await? else {
        return Ok(None);
    };
    let relay = SilentRelay::start(db.url()).await?;
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .answer_within(Some(LIMIT))
        .connect(relay.url())
        .await?;
    Ok(Some((
        OnCallWorld::on(db, pool.clone(), pool).await?,
        relay,
    )))
}

/// What the silence comes in the middle of.
#[derive(Debug, Clone, Copy)]
enum Job {
    /// The one that pages the next level, five minutes after the first.
    NextLevel,
    /// The one that notifies the same person again, five minutes after the first time.
    LaterNotification,
}

/// What became of the pages when PostgreSQL fell silent in the middle of a job.
#[derive(Debug)]
struct Paged {
    /// After how many messages it was to fall silent, and whether the job had so many.
    messages: u64,
    fell_silent: bool,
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

    /// Opens an incident that pages Ada, and falls silent after `messages` of the job that is to
    /// page the next.
    async fn silent_after(
        self,
        w: &OnCallWorld,
        relay: &SilentRelay,
        messages: u64,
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

        relay.fall_silent_after(messages);
        let silent = self.run(w, 6).await;
        let fell_silent = relay.messages_left() == 0;
        relay.fall_silent_after(0);
        if let Err(error) = silent {
            tracing::info!("The job failed after {messages} messages: {error}");
        }
        for minutes in NEXT_RUNS {
            self.run(w, minutes).await?;
        }
        let soon = w.people_notified(Kind::Incident, incident).await?;
        for minutes in LATER_RUNS {
            self.run(w, minutes).await?;
        }
        Ok(Paged {
            messages,
            fell_silent,
            soon,
            in_the_end: w.people_notified(Kind::Incident, incident).await?,
        })
    }
}

/// Runs `job` once for each message after which PostgreSQL may fall silent.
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
        for messages in (first + 1..=MESSAGES).step_by(AT_A_TIME as usize) {
            paged.push(job.silent_after(&w, &relay, messages).await?);
        }
        TestResult::Ok(paged)
    });
    let paged = try_join_all(tests).await?.into_iter().flatten();
    let (last, all): (Vec<Paged>, Vec<Paged>) = paged.partition(|test| test.messages == MESSAGES);
    assert!(last.iter().all(|test| !test.fell_silent), "{last:?}");
    let (soon_and_once, wrong): (Vec<Paged>, Vec<Paged>) = all
        .into_iter()
        .partition(|test| test.soon == job.pages() && test.in_the_end == job.pages());
    assert!(wrong.is_empty(), "{wrong:#?}");
    tracing::info!("Everybody was paged once: {soon_and_once:?}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_next_level_is_paged_once_wherever_postgres_fell_silent() -> TestResult {
    everybody_is_paged_once(Job::NextLevel).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_later_notification_is_sent_once_wherever_postgres_fell_silent() -> TestResult {
    everybody_is_paged_once(Job::LaterNotification).await
}
