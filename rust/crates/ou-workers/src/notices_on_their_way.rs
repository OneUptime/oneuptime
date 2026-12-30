//! The notices that tell people through their notification settings: that they own a new incident,
//! that their shift begins, that a probe is gone. Each is sent behind whoever tells them, so a mail
//! server that does not answer holds up neither the person's other methods nor the next person's
//! notice, no run of a job and nobody's save. They never keep a page waiting: the pages have a line
//! of their own.
//!
//! A server that stops waits for them ([`finish`]).

use ou_delivery_ledger::DeliveryChannel;
use ou_runtime::job_places::WaitsOutside;
use ou_runtime::on_their_way::OnTheirWay;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::future::Future;
use std::sync::LazyLock;
use tokio::sync::oneshot;
use uuid::Uuid;

/// How many notices of one channel are sent at the same time.
const SENT_AT_ONCE: usize = 100;

/// How many of all that are being sent use the database at the same time.
const AT_THE_DATABASE: usize = 4;

static ON_THEIR_WAY: LazyLock<OnTheirWay<DeliveryChannel>> =
    LazyLock::new(|| OnTheirWay::new(SENT_AT_ONCE, AT_THE_DATABASE));

/// By record, the end of what was told of it last.
static TOLD_LAST: LazyLock<Mutex<HashMap<Uuid, oneshot::Receiver<()>>>> =
    LazyLock::new(Mutex::default);

/// Does what follows a notice behind whoever tells of it, such as noting whom it reached. What is
/// being sent comes first.
pub fn start(work: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.start_after_sent(work);
}

/// [`start`], once all that was told of `record` this way before is done: a channel reads what
/// happened to a record in the order it happened, also while its chat is slow.
pub fn start_in_turn(record: Uuid, work: impl Future<Output = ()> + Send + 'static) {
    let (done, is_done) = oneshot::channel::<()>();
    let before = {
        let mut told_last = TOLD_LAST.lock();
        told_last
            .retain(|_, end| matches!(end.try_recv(), Err(oneshot::error::TryRecvError::Empty)));
        told_last.insert(record, is_done)
    };
    start(async move {
        if let Some(before) = before {
            // Its sender is gone once it is done, also when it broke.
            let _ = before.outside().await;
        }
        work.await;
        drop(done);
    });
}

/// Does `work` to its end, also when whoever waits for it is cut off in between: a person who is
/// noted as told gets the notice, and one who got it is noted. None when it broke.
pub async fn to_its_end<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    let (ended, end) = oneshot::channel();
    ON_THEIR_WAY.start(async move {
        // Nobody may wait for it any more.
        let _ = ended.send(work.await);
    });
    end.await.ok()
}

/// Sends a notice through `channel` behind whoever tells somebody, once it is its turn.
pub(crate) fn send(channel: DeliveryChannel, sending: impl Future<Output = ()> + Send + 'static) {
    ON_THEIR_WAY.send(channel, sending);
}

/// How many are not done yet.
pub fn left() -> usize {
    ON_THEIR_WAY.left()
}

/// Waits until all are done, those they start themselves too.
pub async fn finish() {
    ON_THEIR_WAY.finish().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::time::Duration;
    use tokio::time::{sleep, timeout};

    #[tokio::test]
    async fn what_is_told_of_a_record_keeps_its_order_and_holds_up_no_other_record(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = |record: Uuid, what: &'static str, after: Option<oneshot::Receiver<()>>| {
            let told = Arc::clone(&told);
            start_in_turn(record, async move {
                if let Some(answer) = after {
                    let _ = answer.outside().await;
                }
                told.lock().push(what);
            });
        };
        let (payments, search) = (Uuid::new_v4(), Uuid::new_v4());
        let (answers, answer) = oneshot::channel();
        tell(payments, "Ana is on call", Some(answer));
        start_in_turn(payments, async {
            assert!(std::hint::black_box(false), "breaks");
        });
        tell(payments, "Ben is on call", None);
        tell(search, "Cy is on call", None);

        let until = |count: usize| {
            let told = Arc::clone(&told);
            timeout(Duration::from_secs(5), async move {
                while told.lock().len() < count {
                    sleep(Duration::from_millis(1)).await;
                }
            })
        };
        until(1).await?;
        sleep(Duration::from_millis(20)).await;
        assert_eq!(*told.lock(), ["Cy is on call"]);
        answers
            .send(())
            .map_err(|()| "nobody waits for the answer")?;
        until(3).await?;
        assert_eq!(
            *told.lock(),
            ["Cy is on call", "Ana is on call", "Ben is on call"]
        );
        Ok(())
    }

    #[tokio::test]
    async fn work_goes_on_when_whoever_waits_for_it_is_cut_off(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (claims, claimed) = oneshot::channel::<()>();
        let (tells, told) = oneshot::channel();
        let run = to_its_end(async move {
            let _ = claimed.await;
            let _ = tells.send("Ana");
        });
        assert!(timeout(Duration::from_millis(20), run).await.is_err());
        claims
            .send(())
            .map_err(|()| "the work stopped with the run")?;
        assert_eq!(timeout(Duration::from_secs(5), told).await??, "Ana");

        assert_eq!(to_its_end(async { 3 }).await, Some(3));
        let breaks = async { assert!(std::hint::black_box(false), "breaks") };
        assert_eq!(to_its_end(breaks).await, None);
        Ok(())
    }
}
