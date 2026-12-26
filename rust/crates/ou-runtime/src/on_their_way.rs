//! Work that goes on behind whoever asked for it: pages, notices and what follows them, each sent
//! through somebody else's server, which may not answer for minutes. Nobody waits for it, and what
//! waits for one server holds up nothing that goes through another.
//!
//! A server that stops waits for what is on its way ([`OnTheirWay::finish`]).

use crate::job_places::JobPlaces;
use crate::requests;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::hash::Hash;
use std::sync::Arc;
use tokio::sync::{watch, Semaphore};

/// What the places at the database are for: what is sent, before all else.
const SENT: &str = "Sent";
const ELSE: &str = "Else";

/// What is on its way, by the channel `C` it goes through.
pub struct OnTheirWay<C> {
    sent_at_once: usize,
    turns: Mutex<HashMap<C, Arc<Semaphore>>>,
    places: Arc<JobPlaces>,
    left: watch::Sender<usize>,
}

impl<C> fmt::Debug for OnTheirWay<C> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OnTheirWay")
            .field("left", &self.left())
            .field("places", &self.places)
            .finish_non_exhaustive()
    }
}

impl<C> OnTheirWay<C> {
    /// Sends `sent_at_once` of a channel at the same time: the others stand in line, each channel
    /// in its own, so webhooks that do not answer hold up no email. `at_the_database` of them all
    /// use the database at the same time, so few that a storm leaves the requests and the jobs
    /// their connections.
    pub fn new(sent_at_once: usize, at_the_database: usize) -> Self {
        Self {
            sent_at_once,
            turns: Mutex::new(HashMap::new()),
            places: Arc::new(JobPlaces::new(at_the_database, &[SENT])),
            left: watch::Sender::new(0),
        }
    }

    /// Does `work` behind whoever asks for it.
    pub fn start(&self, work: impl Future<Output = ()> + Send + 'static) {
        let counted = Counted::start(&self.left);
        requests::spawn(async move {
            work.await;
            drop(counted);
        });
    }

    /// Does `work` behind whoever asks for it, after what is being sent.
    pub fn start_after_sent(&self, work: impl Future<Output = ()> + Send + 'static) {
        let places = Arc::clone(&self.places);
        self.start(async move {
            places.take(ELSE).await.hold_while(work).await;
        });
    }

    /// How much is not done yet.
    pub fn left(&self) -> usize {
        *self.left.borrow()
    }

    /// Waits until all is done, also what it starts itself.
    pub async fn finish(&self) {
        // It fails only once the sender is gone, which this holds.
        let _ = self.left.subscribe().wait_for(|left| *left == 0).await;
    }
}

impl<C: Eq + Hash> OnTheirWay<C> {
    /// Sends something through `channel` behind whoever asks for it, once it is its turn.
    pub fn send(&self, channel: C, sending: impl Future<Output = ()> + Send + 'static) {
        let turns = Arc::clone(
            self.turns
                .lock()
                .entry(channel)
                .or_insert_with(|| Arc::new(Semaphore::new(self.sent_at_once))),
        );
        let places = Arc::clone(&self.places);
        self.start(async move {
            let _turn = turns.acquire().await;
            places.take(SENT).await.hold_while(sending).await;
        });
    }
}

/// Counted as not done until it is dropped, also when the work panics or is cut off.
struct Counted(watch::Sender<usize>);

impl Counted {
    fn start(left: &watch::Sender<usize>) -> Self {
        left.send_modify(|left| *left += 1);
        Self(left.clone())
    }
}

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.send_modify(|left| *left -= 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job_places::WaitsOutside;
    use std::future::pending;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;
    use tokio::sync::{oneshot, Notify};
    use tokio::time::{sleep, timeout};

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const SOON: Duration = Duration::from_secs(5);

    #[tokio::test]
    async fn a_channel_that_does_not_answer_holds_up_no_other() -> TestResult {
        let on_their_way = OnTheirWay::new(2, 1);
        for _ in 0..3 {
            on_their_way.send("webhook", pending::<()>().outside());
        }
        let (sent, email) = oneshot::channel();
        on_their_way.send("email", async move {
            let _ = sent.send(());
        });
        timeout(SOON, email).await??;
        Ok(())
    }

    #[tokio::test]
    async fn as_many_of_a_channel_are_sent_at_once_as_it_may() -> TestResult {
        let on_their_way = OnTheirWay::new(2, 10);
        let (sending, answer) = (Arc::new(AtomicUsize::new(0)), Arc::new(Notify::new()));
        for _ in 0..5 {
            let (sending, answer) = (Arc::clone(&sending), Arc::clone(&answer));
            on_their_way.send("webhook", async move {
                sending.fetch_add(1, Ordering::SeqCst);
                answer.notified().outside().await;
            });
        }
        for sent in [2, 3, 4, 5] {
            timeout(SOON, async {
                while sending.load(Ordering::SeqCst) < sent {
                    sleep(Duration::from_millis(1)).await;
                }
            })
            .await?;
            sleep(Duration::from_millis(20)).await;
            assert_eq!(sending.load(Ordering::SeqCst), sent);
            answer.notify_one();
        }
        answer.notify_one();
        timeout(SOON, on_their_way.finish()).await?;
        Ok(())
    }

    #[tokio::test]
    async fn few_of_them_use_the_database_at_the_same_time() -> TestResult {
        let on_their_way = OnTheirWay::new(100, 3);
        let at_the_database = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        for _ in 0..50 {
            let (at_the_database, most) = (Arc::clone(&at_the_database), Arc::clone(&most));
            on_their_way.send("push", async move {
                for _ in 0..2 {
                    let now = at_the_database.fetch_add(1, Ordering::SeqCst) + 1;
                    most.fetch_max(now, Ordering::SeqCst);
                    sleep(Duration::from_millis(1)).await;
                    at_the_database.fetch_sub(1, Ordering::SeqCst);
                    sleep(Duration::from_millis(5)).outside().await;
                }
            });
        }
        timeout(SOON, on_their_way.finish()).await?;
        assert_eq!(most.load(Ordering::SeqCst), 3);
        Ok(())
    }

    #[tokio::test]
    async fn the_end_is_waited_for_and_one_that_breaks_counts_as_done() -> TestResult {
        let on_their_way = Arc::new(OnTheirWay::new(2, 2));
        let (answer, waits) = oneshot::channel::<()>();
        on_their_way.start(async { assert!(std::hint::black_box(false), "breaks") });
        let sends = Arc::clone(&on_their_way);
        on_their_way.start(async move {
            // What it starts is waited for too.
            sends.send("email", async move {
                let _ = waits.await;
            });
        });
        assert!(timeout(Duration::from_millis(50), on_their_way.finish())
            .await
            .is_err());
        assert_eq!(on_their_way.left(), 1);
        answer
            .send(())
            .map_err(|()| "nobody waits for the answer")?;
        timeout(SOON, on_their_way.finish()).await?;
        assert_eq!(on_their_way.left(), 0);
        Ok(())
    }
}
