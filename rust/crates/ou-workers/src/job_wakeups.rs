//! How queue workers hear of new jobs at once: PostgreSQL notifies who listens to
//! [`JOBS_NOTIFY_CHANNEL`].
//!
//! Behind a pooler that hands out its connections by transaction, listening succeeds and nothing
//! is heard: the connection goes to the next client (#17260). So an address whose connections
//! stay one session is preferred where there is one, and the listener asks itself now and then
//! whether it hears.
//!
//! A connection whose other end is gone without closing it is as quiet as one on which nobody
//! queues a job, and nothing comes back over it either. While the listener cannot ask itself,
//! PostgreSQL is asked over that connection instead (#17633).

use ou_jobs::{PgJobQueue, JOBS_NOTIFY_CHANNEL};
use sqlx::postgres::PgListener;
use sqlx::PgPool;
use std::time::Duration;
use tokio::sync::{mpsc, watch, Notify};
use uuid::Uuid;

/// How many queue names heard but not yet read are kept: past that a wakeup
/// is dropped, as the queue's worker looks for jobs anyway.
pub(crate) const WAKEUPS_KEPT: usize = 256;

/// What the listener tells itself begins with, which is no queue's name.
const ECHO: &str = "echo:";

/// What the log says first when wakeups do not come.
const LATE: &str = "Queue workers do not hear of new jobs, and look for them every few seconds instead, so each starts up to 10 seconds late";

/// How long the listener waits for what.
#[derive(Debug, Clone, Copy)]
struct Waits {
    /// After a connection was lost or refused, until it is opened again.
    again: Duration,
    /// From one time it asks whether it still hears to the next.
    ask: Duration,
    /// For PostgreSQL's answer, on a new connection too, and for what it told itself to come back.
    answer: Duration,
    /// After a connection that never heard anything, until another is tried: twice as long each
    /// time, up to `deaf_at_most`.
    deaf: Duration,
    deaf_at_most: Duration,
}

const WAITS: Waits = Waits {
    again: Duration::from_secs(1),
    ask: Duration::from_secs(30),
    answer: Duration::from_secs(10),
    deaf: Duration::from_secs(60),
    deaf_at_most: Duration::from_secs(15 * 60),
};

/// Listens from now on and hands each queue's name heard to the receiver, until it is dropped.
/// It listens on a connection of `session` where there is one, whose connections each stay one
/// session, and otherwise on one of `server`, on which jobs are queued.
pub(crate) async fn listen(server: &PgPool, session: Option<&PgPool>) -> mpsc::Receiver<String> {
    listen_with(server, session, WAITS).await
}

async fn listen_with(
    server: &PgPool,
    session: Option<&PgPool>,
    waits: Waits,
) -> mpsc::Receiver<String> {
    let (heard, wakeups) = mpsc::channel(WAKEUPS_KEPT);
    let listener = Listener {
        places: session.into_iter().chain([server]).cloned().collect(),
        server: server.clone(),
        heard,
        waits,
    };
    let opened = listener.open().await;
    tokio::spawn(listener.run(opened));
    wakeups
}

/// How the listener fares.
struct State {
    /// The log says that wakeups do not come.
    is_said: bool,
    /// The connection that listens now has heard what it was told.
    has_heard: bool,
    /// How long to wait after a connection that never heard anything.
    deaf: Duration,
}

/// Why a connection does not listen any more.
enum Ended {
    /// Nobody wants to hear.
    Unwanted,
    /// PostgreSQL's words.
    Lost(String),
    /// What the listener told itself did not come back.
    Unheard,
}

/// A connection that listens, and why the place before it gave none.
struct Opened {
    listener: PgListener,
    place: String,
    refused: Option<String>,
}

struct Listener {
    /// Where to listen, the best place first.
    places: Vec<PgPool>,
    server: PgPool,
    heard: mpsc::Sender<String>,
    waits: Waits,
}

impl Listener {
    /// Listens at the first place that gives a connection, or says why the last gave none.
    async fn open(&self) -> Result<Opened, String> {
        let mut refused = None;
        for place in &self.places {
            let queue = PgJobQueue::new(place.clone());
            let answered = tokio::time::timeout(self.waits.answer, queue.listen())
                .await
                .unwrap_or_else(|_| Err(sqlx::query_read_timeout().into()));
            match answered {
                Ok(listener) => {
                    return Ok(Opened {
                        listener,
                        place: address(place),
                        refused,
                    })
                }
                Err(error) => refused = Some(format!("{}: {error}", address(place))),
            }
        }
        Err(refused.unwrap_or_default())
    }

    async fn run(self, mut opened: Result<Opened, String>) {
        let mut state = State {
            is_said: false,
            has_heard: false,
            deaf: self.waits.deaf,
        };
        loop {
            let ended = match &mut opened {
                Ok(opened) => self.hand_on(&mut opened.listener, &mut state).await,
                Err(refused) => Ended::Lost(std::mem::take(refused)),
            };
            let (trouble, wait) = match ended {
                Ended::Unwanted => return,
                Ended::Lost(error) => (format!("{LATE}: {error}"), self.waits.again),
                // It heard before: the pooler or the network lost the connection unseen.
                Ended::Unheard if state.has_heard => (String::new(), Duration::ZERO),
                Ended::Unheard => {
                    let wait = state.deaf;
                    state.deaf = (wait * 2).min(self.waits.deaf_at_most);
                    (unheard(opened.as_ref().ok()), wait)
                }
            };
            if !trouble.is_empty() && !state.is_said {
                state.is_said = true;
                tracing::warn!("{trouble}");
            }
            // Closed while it waits.
            drop(opened);
            tokio::select! {
                () = self.heard.closed() => return,
                () = tokio::time::sleep(wait) => {}
            }
            state.has_heard = false;
            opened = self.open().await;
        }
    }

    /// Hands on what `listener` hears until it hears no more.
    async fn hand_on(&self, listener: &mut PgListener, state: &mut State) -> Ended {
        // Each question has a number, so that an answer counts for its own question alone.
        let own = format!("{ECHO}{}:", Uuid::new_v4());
        let (answered, mut answers) = watch::channel(0_u64);
        let not_asked = Notify::new();
        let hearing = async {
            loop {
                let told = tokio::select! {
                    told = listener.recv() => told.map(Some),
                    () = not_asked.notified() => self.still_answers(listener).await.map(|()| None),
                };
                match told {
                    Ok(Some(told)) if told.payload().starts_with(ECHO) => {
                        // The others are of other servers.
                        let number = told.payload().strip_prefix(&own);
                        if let Some(number) = number.and_then(|number| number.parse().ok()) {
                            answered.send_replace(number);
                        }
                    }
                    Ok(Some(told)) => drop(self.heard.try_send(told.payload().to_string())),
                    Ok(None) => {}
                    Err(error) => return Ended::Lost(error.to_string()),
                }
            }
        };
        let asking = async {
            let mut number = 0;
            loop {
                number += 1;
                let question = format!("{own}{number}");
                let asked = tokio::time::timeout(self.waits.answer, self.ask(&question)).await;
                if matches!(asked, Ok(Ok(()))) {
                    let own_answer = answers.wait_for(|answer| *answer == number);
                    let answer = tokio::time::timeout(self.waits.answer, own_answer);
                    if answer.await.is_err() {
                        return Ended::Unheard;
                    }
                    state.has_heard = true;
                    state.deaf = self.waits.deaf;
                    if std::mem::take(&mut state.is_said) {
                        tracing::info!("Queue workers hear of new jobs as they are queued again.");
                    }
                } else {
                    // Where it cannot ask, no job can be queued either. Only then is the
                    // connection that listens asked itself: behind a pooler, what the listener
                    // told itself could come with that answer, and otherwise never does.
                    not_asked.notify_one();
                }
                tokio::time::sleep(self.waits.ask).await;
            }
        };
        tokio::select! {
            () = self.heard.closed() => Ended::Unwanted,
            ended = hearing => ended,
            ended = asking => ended,
        }
    }

    /// Whether PostgreSQL still answers over the connection that listens.
    async fn still_answers(&self, listener: &mut PgListener) -> Result<(), sqlx::Error> {
        let asked = sqlx::query("SELECT 1").execute(&mut **listener);
        match tokio::time::timeout(self.waits.answer, asked).await {
            Ok(answer) => answer.map(drop),
            Err(_) => Err(sqlx::query_read_timeout()),
        }
    }

    /// Tells every listener `question`, as who queues a job tells them its queue.
    async fn ask(&self, question: &str) -> Result<(), sqlx::Error> {
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(question)
            .execute(&self.server)
            .await
            .map(|_| ())
    }
}

/// What the log says when what the listener told itself did not come back.
fn unheard(opened: Option<&Opened>) -> String {
    let place = opened.map(|opened| opened.place.as_str());
    let refused = opened.and_then(|opened| opened.refused.as_deref());
    format!(
        "{LATE}: PostgreSQL's notifications do not come through the connection pooler at {}.{} Set DATABASE_DIRECT_HOST and DATABASE_DIRECT_PORT to PostgreSQL's own address, or let the pooler hand out its connections by session.",
        place.unwrap_or_default(),
        refused.map_or_else(String::new, |refused| format!(
            " A connection that stays one session was refused by {refused}."
        )),
    )
}

/// Where `pool` connects to, as an operator knows it.
fn address(pool: &PgPool) -> String {
    let options = pool.connect_options();
    format!(
        "{}:{}/{}",
        options.get_host(),
        options.get_port(),
        options.get_database().unwrap_or_default()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_jobs::EnqueueJob;
    use ou_testkit::{
        CapturedLog, PreparedStatements, SilentRelay, TestPgDatabase, TestPgRole, TransactionPooler,
    };
    use serde_json::json;
    use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
    use tokio::time::{timeout, Instant};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const QUICK: Waits = Waits {
        again: Duration::from_millis(50),
        ask: Duration::from_millis(100),
        answer: Duration::from_millis(500),
        deaf: Duration::from_millis(50),
        deaf_at_most: Duration::from_millis(200),
    };

    /// A database with the queue's tables behind a pooler that hands out its connections by
    /// transaction.
    struct Behind {
        _db: TestPgDatabase,
        _pooler: TransactionPooler,
        /// Reaches the database itself.
        direct: PgPool,
        /// Goes through the pooler.
        pooled: PgPool,
    }

    async fn behind_a_pooler() -> Result<Option<Behind>, Box<dyn std::error::Error>> {
        let Some(db) = TestPgDatabase::create_empty().await? else {
            return Ok(None);
        };
        let direct = db.connect().await?;
        PgJobQueue::new(direct.clone()).ensure_schema().await?;
        let pooler = TransactionPooler::start(db.url(), PreparedStatements::Kept).await?;
        let pooled = PgPoolOptions::new()
            .max_connections(4)
            .connect(pooler.url())
            .await?;
        Ok(Some(Behind {
            _db: db,
            _pooler: pooler,
            direct,
            pooled,
        }))
    }

    /// Waits until the log holds `count` lines with `words`.
    async fn until_said(log: &CapturedLog, words: &str, count: usize) -> TestResult {
        let give_up_at = Instant::now() + Duration::from_secs(20);
        loop {
            let lines = log.lines();
            if lines.iter().filter(|line| line.contains(words)).count() >= count {
                return Ok(());
            }
            if Instant::now() > give_up_at {
                return Err(format!("never said {words:?}: {lines:?}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn times_said(log: &CapturedLog, words: &str) -> usize {
        log.lines()
            .iter()
            .filter(|line| line.contains(words))
            .count()
    }

    #[tokio::test]
    async fn behind_a_pooler_a_job_is_heard_of_at_once_over_a_connection_of_its_own() -> TestResult
    {
        let place = ou_testkit::or_skip!(behind_a_pooler().await?);
        let mut wakeups = listen(&place.pooled, Some(&place.direct)).await;
        let queue = PgJobQueue::new(place.pooled.clone());
        let mut fastest = Duration::MAX;
        for name in ["Telemetry", "Worker", "Workflow"] {
            let queued_at = Instant::now();
            queue.enqueue(&EnqueueJob::new(name, json!({}))).await?;
            let heard = timeout(Duration::from_secs(10), wakeups.recv()).await?;
            assert_eq!(heard.as_deref(), Some(name));
            fastest = fastest.min(queued_at.elapsed());
        }
        assert!(fastest < Duration::from_millis(500), "{fastest:?}");
        Ok(())
    }

    /// Without such a connection nothing is heard: said once, with what to set, however often it
    /// is tried again.
    #[tokio::test]
    async fn a_listener_that_does_not_hear_itself_says_so_once() -> TestResult {
        let place = ou_testkit::or_skip!(behind_a_pooler().await?);
        let log = CapturedLog::default();
        let _listening = log.listen();
        let wakeups = listen_with(&place.pooled, None, QUICK).await;
        until_said(&log, "Queue workers do not hear of new jobs", 1).await?;
        tokio::time::sleep(Duration::from_secs(3)).await;
        let said: Vec<String> = log
            .lines()
            .into_iter()
            .filter(|line| line.contains("Queue workers"))
            .collect();
        let [said] = said.as_slice() else {
            return Err(format!("said {said:?}").into());
        };
        let options = place.pooled.connect_options();
        let address = format!("the connection pooler at 127.0.0.1:{}/", options.get_port());
        for part in [
            "WARN",
            address.as_str(),
            "Set DATABASE_DIRECT_HOST and DATABASE_DIRECT_PORT to PostgreSQL's own address",
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
        drop(wakeups);

        // An address of its own that gives no connection is named as well.
        let nowhere = PgPoolOptions::new()
            .acquire_timeout(Duration::from_secs(2))
            .connect_lazy_with(
                (*place.direct.connect_options())
                    .clone()
                    .database("no_such_place"),
            );
        let _wakeups = listen_with(&place.pooled, Some(&nowhere), QUICK).await;
        let refused = "A connection that stays one session was refused by 127.0.0.1:";
        until_said(&log, refused, 1).await?;
        until_said(&log, "\"no_such_place\" does not exist", 1).await
    }

    /// Once notifications come again, or a lost connection is back, the log says so.
    #[tokio::test]
    async fn a_listener_that_lost_its_connection_hears_again() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        // Its only connection is the one that listens, and is known by its name.
        let named = (*pool.connect_options())
            .clone()
            .application_name("listens");
        let own = PgPoolOptions::new().connect_lazy_with(named);
        let log = CapturedLog::default();
        let _listening = log.listen();
        let mut wakeups = listen_with(&pool, Some(&own), QUICK).await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert_eq!(times_said(&log, "Queue workers"), 0, "{:?}", log.lines());

        let ended: i64 = sqlx::query_scalar(
            "SELECT COUNT(pg_terminate_backend(pid)) FROM pg_stat_activity \
              WHERE datname = current_database() AND application_name = 'listens'",
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(ended, 1);
        let give_up_at = Instant::now() + Duration::from_secs(20);
        loop {
            queue.enqueue(&EnqueueJob::new("Worker", json!({}))).await?;
            if let Ok(heard) = timeout(Duration::from_millis(300), wakeups.recv()).await {
                assert_eq!(heard.as_deref(), Some("Worker"));
                break;
            }
            assert!(Instant::now() < give_up_at, "{:?}", log.lines());
        }
        // Each trouble said is followed by its end.
        let troubles = times_said(&log, "Queue workers do not hear of new jobs");
        until_said(
            &log,
            "Queue workers hear of new jobs as they are queued again",
            troubles,
        )
        .await
    }

    /// When PostgreSQL's machine is gone without closing the connection that listens, nothing
    /// would ever be heard on it again. It is asked over it, and once it does not answer the
    /// listener opens another (#17633).
    #[tokio::test]
    async fn queued_jobs_are_heard_of_again_after_postgres_fell_silent() -> TestResult {
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let relay = SilentRelay::start(db.url()).await?;
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        let through_relay = PgPool::connect(relay.url()).await?;
        let mut wakeups = listen_with(&through_relay, None, QUICK).await;
        let job = EnqueueJob::new("Worker", json!({}));
        queue.enqueue(&job).await?;
        assert_eq!(wakeups.recv().await.as_deref(), Some("Worker"));

        relay.fall_silent();
        let heard = async {
            loop {
                // The first are queued before anybody listens again.
                let queued = queue.enqueue(&job).await;
                let next = timeout(Duration::from_millis(500), wakeups.recv());
                if let (Ok(_), Ok(Some(heard))) = (queued, next.await) {
                    return heard;
                }
            }
        };
        assert_eq!(timeout(Duration::from_secs(30), heard).await?, "Worker");
        Ok(())
    }

    /// Once PostgreSQL's password is rotated, the listener opens its next connection with the one
    /// the pool has by then (#17484).
    #[tokio::test]
    async fn queued_jobs_are_heard_of_again_after_the_password_was_rotated() -> TestResult {
        let role = ou_testkit::or_skip!(TestPgRole::create("the-first-password").await?);
        let db = ou_testkit::or_skip!(TestPgDatabase::create_empty().await?);
        let options: PgConnectOptions = db.url().parse()?;
        let options = options
            .username(role.name())
            .options([("idle_session_timeout", "300000")]);
        let pool = PgPoolOptions::new()
            .connect_with(options.clone().password("the-first-password"))
            .await?;
        let queue = PgJobQueue::new(pool.clone());
        queue.ensure_schema().await?;
        let mut wakeups = listen_with(&pool, None, QUICK).await;

        role.rotate("the-second-password").await?;
        pool.set_connect_options(options.password("the-second-password"));
        let heard = async {
            loop {
                // The first may be queued before anybody listens again.
                let queued = queue.enqueue(&EnqueueJob::new("Worker", json!({}))).await;
                let next = timeout(Duration::from_millis(500), wakeups.recv());
                if let (Ok(_), Ok(Some(heard))) = (queued, next.await) {
                    return heard;
                }
            }
        };
        assert_eq!(timeout(Duration::from_secs(30), heard).await?, "Worker");
        Ok(())
    }
}
