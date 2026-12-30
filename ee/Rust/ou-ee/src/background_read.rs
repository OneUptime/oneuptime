//! A read of the database in the background, for what a page or an email shows without waiting
//! for it.

use parking_lot::Mutex;
use std::fmt;
use std::future::Future;
use tokio::runtime::Handle;
use tokio::task::JoinHandle;

/// Runs one read in the background at a time (`inFlightLoad`).
#[derive(Default)]
pub(crate) struct BackgroundRead(Mutex<Option<JoinHandle<()>>>);

impl fmt::Debug for BackgroundRead {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BackgroundRead")
            .field("is_running", &self.is_running())
            .finish()
    }
}

impl BackgroundRead {
    /// Whether the last read started is still on its way.
    pub(crate) fn is_running(&self) -> bool {
        self.0
            .lock()
            .as_ref()
            .is_some_and(|read| !read.is_finished())
    }

    /// Starts `read`, unless one is still on its way or no runtime is there to run it.
    pub(crate) fn start(&self, read: impl Future<Output = ()> + Send + 'static) {
        let mut running = self.0.lock();
        let is_free = running.as_ref().is_none_or(JoinHandle::is_finished);
        if let (true, Ok(runtime)) = (is_free, Handle::try_current()) {
            *running = Some(ou_runtime::requests::spawn_on(&runtime, read));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::sync::Notify;

    #[tokio::test]
    async fn one_read_runs_at_a_time_and_another_starts_once_it_ended() {
        let background = BackgroundRead::default();
        let reads = Arc::new(AtomicUsize::new(0));
        let answer = Arc::new(Notify::new());
        let read = || {
            let (reads, answer) = (Arc::clone(&reads), Arc::clone(&answer));
            async move {
                answer.notified().await;
                reads.fetch_add(1, Ordering::SeqCst);
            }
        };
        assert!(!background.is_running());
        background.start(read());
        background.start(read());
        assert_eq!(
            format!("{background:?}"),
            "BackgroundRead { is_running: true }"
        );

        for expected in 1..=2 {
            answer.notify_one();
            while background.is_running() {
                tokio::task::yield_now().await;
            }
            assert_eq!(reads.load(Ordering::SeqCst), expected);
            background.start(read());
        }
    }

    #[test]
    fn nothing_is_read_without_a_runtime() {
        let background = BackgroundRead::default();
        background.start(std::future::ready(()));
        assert!(!background.is_running());
    }
}
