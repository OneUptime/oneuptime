//! How long a job of a queue may take.
//!
//! A job that goes on past its time limit is cut off. The answers of a model that it waits for do not
//! count: how long a model has for an answer is set on its provider, and a slow one would be cut off
//! by a limit that is meant for the job's own work. All the same, a job that asks about one thing
//! after another ends after half a day: a model that never answers would hold it for longer.

use std::future::{pending, Future};
use std::time::Duration;
use tokio::sync::watch;
use tokio::time::{sleep, sleep_until, Instant};

/// The longest a job goes on, with all that it waits for.
const IN_ALL: Duration = Duration::from_secs(12 * 60 * 60);

tokio::task_local! {
    /// The time of the job this task runs.
    static OF_THIS_JOB: watch::Sender<Time>;
}

/// What a job has left of its time.
#[derive(Debug, Clone, Copy)]
struct Time {
    /// How much it had left at `since`.
    left: Duration,
    since: Instant,
    /// How many things it waits for that do not count. None of its time passes while there are any.
    waits: usize,
}

impl Time {
    /// When it is up, as long as the job waits for nothing more that does not count.
    fn is_up_at(&self) -> Option<Instant> {
        if self.waits > 0 {
            return None;
        }
        self.since.checked_add(self.left)
    }
}

/// A wait that does not count, from its start until it ends or is given up.
struct Waits(watch::Sender<Time>);

impl Waits {
    fn start(time: &watch::Sender<Time>) -> Self {
        time.send_modify(|time| {
            if time.waits == 0 {
                time.left = time.left.saturating_sub(time.since.elapsed());
            }
            time.waits += 1;
        });
        Self(time.clone())
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        self.0.send_modify(|time| {
            time.waits -= 1;
            time.since = Instant::now();
        });
    }
}

/// Does `job`, and gives it up once it has taken `limit`, or half a day with all that it waited for:
/// nothing then.
pub async fn within<F: Future>(limit: Duration, job: F) -> Option<F::Output> {
    let time = watch::Sender::new(Time {
        left: limit,
        since: Instant::now(),
        waits: 0,
    });
    let mut changes = time.subscribe();
    let is_up = async move {
        loop {
            let is_up_at = changes.borrow_and_update().is_up_at();
            let is_up = async {
                match is_up_at {
                    Some(at) => sleep_until(at).await,
                    None => pending().await,
                }
            };
            tokio::select! {
                () = is_up => return,
                // It fails only once the job is over.
                _ = changes.changed() => {}
            }
        }
    };
    tokio::select! {
        biased;
        done = OF_THIS_JOB.scope(time, job) => Some(done),
        () = is_up => None,
        () = sleep(IN_ALL.max(limit)) => None,
    }
}

/// Waits for `answer`, which takes none of the time of the job that waits for it. Outside a job it is
/// only waited for.
pub async fn not_counted<F: Future>(answer: F) -> F::Output {
    let _waits = OF_THIS_JOB.try_with(Waits::start).ok();
    answer.await
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIMIT: Duration = Duration::from_secs(60);
    const LONG: Duration = Duration::from_secs(900);

    #[tokio::test(start_paused = true)]
    async fn a_job_that_goes_on_past_its_limit_is_given_up() {
        let started = Instant::now();
        assert_eq!(within(LIMIT, async { "done" }).await, Some("done"));
        assert_eq!(within(LIMIT, sleep(LIMIT * 2)).await, None);
        assert_eq!(started.elapsed(), LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn the_answer_of_a_model_takes_none_of_its_time() {
        let started = Instant::now();
        let job = async {
            sleep(LIMIT / 2).await;
            for _ in 0..2 {
                not_counted(sleep(LONG)).await;
            }
            sleep(LIMIT / 4).await;
            started.elapsed()
        };
        assert_eq!(within(LIMIT, job).await, Some(LONG * 2 + LIMIT / 4 * 3));

        // What it does itself counts, before the answer and after it.
        let started = Instant::now();
        let job = async {
            sleep(LIMIT / 2).await;
            not_counted(sleep(LONG)).await;
            sleep(LIMIT).await;
        };
        assert_eq!(within(LIMIT, job).await, None);
        assert_eq!(started.elapsed(), LONG + LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn answers_it_waits_for_at_once_take_none_until_the_last_came() {
        let started = Instant::now();
        let job = async {
            tokio::join!(
                not_counted(sleep(LONG)),
                not_counted(not_counted(sleep(LONG * 2))),
            );
            sleep(LIMIT * 2).await;
        };
        assert_eq!(within(LIMIT, job).await, None);
        assert_eq!(started.elapsed(), LONG * 2 + LIMIT);
    }

    #[tokio::test(start_paused = true)]
    async fn a_model_that_never_answers_holds_no_job_for_ever() {
        let started = Instant::now();
        let asks_again_and_again = async {
            for _ in 0..1_000 {
                not_counted(sleep(LONG)).await;
            }
        };
        assert_eq!(within(LIMIT, asks_again_and_again).await, None);
        assert_eq!(started.elapsed(), IN_ALL);
    }

    #[tokio::test(start_paused = true)]
    async fn an_answer_that_is_given_up_on_leaves_the_job_its_time() {
        let started = Instant::now();
        let job = async {
            let given_up = tokio::time::timeout(LONG, not_counted(sleep(LONG * 2))).await;
            assert!(given_up.is_err());
            sleep(LIMIT * 2).await;
        };
        assert_eq!(within(LIMIT, job).await, None);
        assert_eq!(started.elapsed(), LONG + LIMIT);
        // Outside a job it is only waited for.
        assert_eq!(not_counted(async { 3 }).await, 3);
    }
}
