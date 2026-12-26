//! Relay telling an on-call run's record feed (incident, alert, incident episode, or alert
//! episode) when a run is created, released from waiting, or stopped by a crate that cannot
//! depend on `ou-domain-incidents` directly (`ou-notifications`, `ou-monitor`, `ou-ai`).
//!
//! The server fills an [`OnCallRunFeedRelay`] with `ou-domain-incidents`' `PagingFeed` once
//! the incidents domain is built; until then (and in unit tests without it) calls are no-ops.

use async_trait::async_trait;
use std::fmt;
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// What a run says that is about to start (`ON_CALL_RUN_SCHEDULED_MESSAGE`). The Dashboard reads
/// a run's sentences back, to say them in the reader's language.
pub const ON_CALL_RUN_SCHEDULED_MESSAGE: &str = "Scheduled.";

/// What a run says from its start until its first level was paged
/// (`ON_CALL_RUN_EXECUTION_STARTED_MESSAGE`).
pub const ON_CALL_RUN_EXECUTION_STARTED_MESSAGE: &str = "Execution started...";

/// What happened to an `OnCallDutyPolicyExecutionLog` row, for its record's feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnCallRunFeedNews {
    /// A policy run was inserted (`onCreateSuccess`): started paging or waiting to page.
    Created,
    /// A waiting run was released and started paging (`startWaitingRun` / AI hold release).
    StartedFromWaiting,
    /// A run's status was updated (`onUpdateSuccess`): how it ended, when that is news.
    StatusWritten,
}

/// Implemented by `ou-domain-incidents`' `PagingFeed` to write record feed entries for on-call
/// runs mutated outside `ou-domain-incidents`.
#[async_trait]
pub trait OnCallRunFeedTeller: Send + Sync + fmt::Debug {
    /// Writes the feed entry for `run_id` described by `news`.
    async fn tell_run(&self, run_id: Uuid, news: OnCallRunFeedNews);

    /// Idempotently ensures an existing `Waiting` run's `"is not paging yet"` feed entry was
    /// written (`OnCallDutyPolicyExecutionLogService.recoverWaitingFeedEntry`).
    async fn recover_waiting_run(&self, run_id: Uuid);

    /// Brings the chat message of the run `run_id` up to date, behind whoever asks.
    fn draw_run(&self, run_id: Uuid);
}

/// Shared relay filled once by the app layer with `ou-domain-incidents`' `PagingFeed`.
#[derive(Clone, Default)]
pub struct OnCallRunFeedRelay(Arc<OnceLock<Arc<dyn OnCallRunFeedTeller>>>);

impl fmt::Debug for OnCallRunFeedRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("OnCallRunFeedRelay")
            .field(&self.0.get().is_some())
            .finish()
    }
}

impl OnCallRunFeedRelay {
    /// Installs the underlying teller once. Returns `true` if this call installed it.
    pub fn fill(&self, teller: Arc<dyn OnCallRunFeedTeller>) -> bool {
        self.0.set(teller).is_ok()
    }

    /// Returns the installed teller, if any.
    pub fn get(&self) -> Option<&Arc<dyn OnCallRunFeedTeller>> {
        self.0.get()
    }

    /// Relays `news` for `run_id` if a teller has been installed.
    pub async fn tell_run(&self, run_id: Uuid, news: OnCallRunFeedNews) {
        if let Some(teller) = self.0.get() {
            teller.tell_run(run_id, news).await;
        }
    }

    /// Relays a waiting-run feed recovery request for `run_id` if a teller has been installed.
    pub async fn recover_waiting_run(&self, run_id: Uuid) {
        if let Some(teller) = self.0.get() {
            teller.recover_waiting_run(run_id).await;
        }
    }

    /// Brings the chat message of the run `run_id` up to date if a teller has been installed.
    pub fn draw_run(&self, run_id: Uuid) {
        if let Some(teller) = self.0.get() {
            teller.draw_run(run_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parking_lot::Mutex;

    #[derive(Debug, Default)]
    struct RecordingTeller {
        events: Mutex<Vec<(Uuid, OnCallRunFeedNews)>>,
        recovered: Mutex<Vec<Uuid>>,
        drawn: Mutex<Vec<Uuid>>,
    }

    #[async_trait]
    impl OnCallRunFeedTeller for RecordingTeller {
        async fn tell_run(&self, run_id: Uuid, news: OnCallRunFeedNews) {
            self.events.lock().push((run_id, news));
        }

        async fn recover_waiting_run(&self, run_id: Uuid) {
            self.recovered.lock().push(run_id);
        }

        fn draw_run(&self, run_id: Uuid) {
            self.drawn.lock().push(run_id);
        }
    }

    #[tokio::test]
    async fn relay_fills_once_and_forwards_events_across_clones() {
        let relay = OnCallRunFeedRelay::default();
        let clone = relay.clone();
        let id = Uuid::new_v4();
        clone.tell_run(id, OnCallRunFeedNews::Created).await;
        assert!(clone.get().is_none());

        let recorder = Arc::new(RecordingTeller::default());
        assert!(relay.fill(Arc::clone(&recorder) as Arc<dyn OnCallRunFeedTeller>));
        assert!(!relay.fill(Arc::clone(&recorder) as Arc<dyn OnCallRunFeedTeller>));
        assert_eq!(format!("{clone:?}"), "OnCallRunFeedRelay(true)");

        clone.tell_run(id, OnCallRunFeedNews::StatusWritten).await;
        clone.recover_waiting_run(id).await;
        clone.draw_run(id);
        assert_eq!(
            *recorder.events.lock(),
            vec![(id, OnCallRunFeedNews::StatusWritten)]
        );
        assert_eq!(*recorder.recovered.lock(), vec![id]);
        assert_eq!(*recorder.drawn.lock(), vec![id]);
    }
}
