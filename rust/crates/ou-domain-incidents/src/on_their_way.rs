//! What pages people behind whoever asked for it: a run that pages its first level, each
//! notification that is sent, and what follows a page, such as the chat message that says how
//! far its run is. Nobody waits for them, neither the request that opens an incident nor the job
//! that runs every minute, so a provider that does not answer holds up nobody else's page. Node
//! never waits for one either. The alerts linked to an incident follow it here too, once somebody
//! moved it.
//!
//! A server that stops waits for them ([`finish`]). A notification it cannot wait for stays
//! "Sending", and the job that runs every minute sends it again, here or on another server
//! (`policy_runs::user_on_call_pending`).

use crate::live_notifications::DispatchChannel;
use ou_runtime::job_places::JobPlaces;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use tokio::sync::{watch, Semaphore};

/// How many notifications of one channel are sent at the same time. The others stand in line,
/// each channel in its own: webhooks that do not answer hold up no email.
const SENT_AT_ONCE: usize = 100;

/// How many of all that are being sent use the database at the same time: so few that a storm of
/// pages leaves the requests and the jobs their connections.
const AT_THE_DATABASE: usize = 4;

/// What the places at the database are for, the pages first.
const PAGES: &str = "Pages";
const AFTER_PAGES: &str = "After pages";

static ON_THEIR_WAY: LazyLock<OnTheirWay> =
    LazyLock::new(|| OnTheirWay::new(SENT_AT_ONCE, AT_THE_DATABASE));

/// Does `work` behind whoever asks for it.
pub(crate) fn start(work: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.start(work);
}

/// Does what follows a page behind whoever pages: draws its run's chat message again, tells its
/// policy's owners. The pages come first.
pub(crate) fn after_pages(work: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.after_pages(work);
}

/// Sends a notification of `channel` behind whoever pages, once it is its turn.
pub(crate) fn send(channel: DispatchChannel, sending: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.send(channel, sending);
}

/// How many are not done yet.
pub fn left() -> usize {
    *ON_THEIR_WAY.left.borrow()
}

/// Waits until all are done, those they start themselves too.
pub async fn finish() {
    ON_THEIR_WAY.finish().await;
}

struct OnTheirWay {
    sent_at_once: usize,
    turns: Mutex<HashMap<DispatchChannel, Arc<Semaphore>>>,
    places: Arc<JobPlaces>,
    left: watch::Sender<usize>,
}

impl OnTheirWay {
    fn new(sent_at_once: usize, at_the_database: usize) -> Self {
        Self {
            sent_at_once,
            turns: Mutex::new(HashMap::new()),
            places: Arc::new(JobPlaces::new(at_the_database, &[PAGES])),
            left: watch::Sender::new(0),
        }
    }

    fn start(&self, work: impl Future<Output = ()> + Send + 'static) {
        let counted = Counted::start(&self.left);
        ou_runtime::requests::spawn(async move {
            work.await;
            drop(counted);
        });
    }

    fn send(&self, channel: DispatchChannel, sending: impl Future<Output = ()> + Send + 'static) {
        let turns = Arc::clone(
            self.turns
                .lock()
                .entry(channel)
                .or_insert_with(|| Arc::new(Semaphore::new(self.sent_at_once))),
        );
        let places = Arc::clone(&self.places);
        self.start(async move {
            let _turn = turns.acquire().await;
            places.take(PAGES).await.hold_while(sending).await;
        });
    }

    fn after_pages(&self, work: impl Future<Output = ()> + Send + 'static) {
        let places = Arc::clone(&self.places);
        self.start(async move {
            places.take(AFTER_PAGES).await.hold_while(work).await;
        });
    }

    async fn finish(&self) {
        // It fails only once the sender is gone, which this holds.
        let _ = self.left.subscribe().wait_for(|left| *left == 0).await;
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
    use ou_runtime::job_places::WaitsOutside;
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
            on_their_way.send(DispatchChannel::Webhook, pending::<()>().outside());
        }
        let (sent, email) = oneshot::channel();
        on_their_way.send(DispatchChannel::Email, async move {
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
            on_their_way.send(DispatchChannel::Webhook, async move {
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
            on_their_way.send(DispatchChannel::Push, async move {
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
            sends.send(DispatchChannel::Email, async move {
                let _ = waits.await;
            });
        });
        assert!(timeout(Duration::from_millis(50), on_their_way.finish())
            .await
            .is_err());
        assert_eq!(*on_their_way.left.borrow(), 1);
        answer
            .send(())
            .map_err(|()| "nobody waits for the answer")?;
        timeout(SOON, on_their_way.finish()).await?;
        assert_eq!(*on_their_way.left.borrow(), 0);
        Ok(())
    }
}
