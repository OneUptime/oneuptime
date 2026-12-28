//! The calls a gateway has in progress. One that is stopped takes no new call, and lets these come
//! to their end first.

use std::time::Duration;

use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::task_tracker::TaskTrackerToken;
use tokio_util::task::TaskTracker;

/// One call in progress: the gateway's stop waits until it is dropped.
pub(crate) type CallInProgress = TaskTrackerToken;

#[derive(Debug, Clone, Default)]
pub(crate) struct CallsInProgress {
    stopping: CancellationToken,
    calls: TaskTracker,
}

impl CallsInProgress {
    /// Takes a new call; none once the gateway is being stopped.
    pub(crate) fn begin(&self) -> Option<CallInProgress> {
        // Counted before the look: a stop that begins now either waits for it or is seen here.
        let call = self.go_on();
        (!self.are_ending()).then_some(call)
    }

    /// Holds the stop for what is still to be done about a call that was taken.
    pub(crate) fn go_on(&self) -> CallInProgress {
        self.calls.token()
    }

    /// Whether the gateway is being stopped, and takes no new call.
    pub(crate) fn are_ending(&self) -> bool {
        self.stopping.is_cancelled()
    }

    /// Takes no new call from now on.
    pub(crate) fn take_no_more(&self) {
        self.stopping.cancel();
        self.calls.close();
    }

    /// Takes no new call, and waits up to `within` for those in progress to end: how many did not.
    pub(crate) async fn finish(&self, within: Duration) -> usize {
        self.take_no_more();
        match timeout(within, self.calls.wait()).await {
            Ok(()) => 0,
            Err(_) => self.calls.len(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_stop_waits_for_the_calls_there_are_and_no_new_one_is_taken(
    ) -> Result<(), &'static str> {
        let calls = CallsInProgress::default();
        let call = calls.begin().ok_or("the first call was not taken")?;
        let ends = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            drop(call);
        });
        let stop = {
            let calls = calls.clone();
            tokio::spawn(async move { calls.finish(Duration::from_secs(60)).await })
        };
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(calls.are_ending());
        assert!(calls.begin().is_none());
        assert!(!stop.is_finished());
        assert_eq!(stop.await.ok(), Some(0));
        assert!(ends.is_finished());

        // One that does not end in time is counted.
        let _call = calls.go_on();
        assert_eq!(calls.finish(Duration::from_secs(60)).await, 1);
        Ok(())
    }
}
