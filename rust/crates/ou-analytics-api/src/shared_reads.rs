//! Those who ask the same thing at one time share the answer worked out for the first (Node's
//! `SingleFlight`): a dashboard that several people open, or one with the same panel twice.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;

use parking_lot::Mutex;
use tokio::sync::OnceCell;

type Waiting<T> = Mutex<HashMap<String, Arc<OnceCell<T>>>>;

/// The answers being worked out, each by its question.
#[derive(Debug)]
pub(crate) struct SharedReads<T>(Arc<Waiting<T>>);

impl<T> Clone for SharedReads<T> {
    fn clone(&self) -> Self {
        Self(Arc::clone(&self.0))
    }
}

impl<T> Default for SharedReads<T> {
    fn default() -> Self {
        Self(Arc::default())
    }
}

impl<T: Clone> SharedReads<T> {
    /// The answer to `question`: the one already being worked out, else what `read` finds. Where
    /// the one who reads goes away, the next who waits reads in their place.
    pub(crate) async fn read<F>(&self, question: &str, read: impl FnOnce() -> F) -> T
    where
        F: Future<Output = T>,
    {
        let cell = Arc::clone(self.0.lock().entry(question.to_string()).or_default());
        let asker = Asker {
            waiting: &self.0,
            question,
            cell,
        };
        asker.cell.get_or_init(read).await.clone()
    }
}

/// One who waits for an answer. The last to go, with it or without, takes the question along.
struct Asker<'a, T> {
    waiting: &'a Waiting<T>,
    question: &'a str,
    cell: Arc<OnceCell<T>>,
}

impl<T> Drop for Asker<'_, T> {
    fn drop(&mut self) {
        let mut waiting = self.waiting.lock();
        // Held here and in the map: nobody else asks.
        if Arc::strong_count(&self.cell) == 2 {
            waiting.remove(self.question);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Notify;

    #[tokio::test]
    async fn those_who_ask_at_one_time_share_a_read_and_the_next_reads_again() {
        let reads = SharedReads::<usize>::default();
        let (count, go) = (AtomicUsize::new(0), Notify::new());
        let read = || async {
            go.notified().await;
            count.fetch_add(1, Ordering::SeqCst) + 1
        };

        let (one, two, other, ()) = tokio::join!(
            reads.read("pods", read),
            reads.read("pods", read),
            reads.read("nodes", || async { 40 }),
            async {
                tokio::task::yield_now().await;
                go.notify_one();
            }
        );
        assert_eq!((one, two, other), (1, 1, 40));

        go.notify_one();
        assert_eq!(reads.read("pods", read).await, 2);
        assert!(reads.0.lock().is_empty());
    }

    #[tokio::test]
    async fn who_waits_reads_when_the_first_goes_away() {
        let reads = SharedReads::<&str>::default();
        let gone = reads.clone();
        let first = tokio::spawn(async move {
            gone.read("pods", std::future::pending).await;
        });
        while reads.0.lock().is_empty() {
            tokio::task::yield_now().await;
        }

        let second = reads.read("pods", || async { "api-1" });
        let (answer, ()) = tokio::join!(second, async {
            tokio::task::yield_now().await;
            first.abort();
        });
        assert_eq!(answer, "api-1");
        assert!(first.await.is_err());
        assert!(reads.0.lock().is_empty());
    }
}
