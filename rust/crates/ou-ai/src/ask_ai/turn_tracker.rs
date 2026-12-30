//! Tracks background Ask AI and investigation-thread turns in flight on this server so
//! graceful shutdown waits for them to finish or interrupts them cleanly before exiting
//! (rather than leaving `AIConversationMessage` in `InProgress` and `AIRun` in `Running`
//! until the 12-minute stale-run sweeper notices).

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use uuid::Uuid;

use super::store::AskAiStore;

/// Same wording as `run_queue::SilentRun::end_answer` for a run ended by a server restart.
pub(crate) const STALE_RUN_MESSAGE: &str = "The run stopped reporting progress and was marked as stale. The server processing it may have restarted.";

/// Same wording as `run_queue::SilentRun::end_answer` for the interrupted assistant message.
pub(crate) const INTERRUPTED_FOR_RESTART_MESSAGE: &str =
    "This response was interrupted because the server processing it restarted. Please ask again.";

/// Reserve kept out of the drain budget to abort and mark unfinished turns in PostgreSQL.
const INTERRUPTED_FINALIZE_RESERVE: Duration = Duration::from_secs(3);

/// Minimum budget spent writing restart interruption updates even if the overall budget expired.
const MIN_FINALIZE_BUDGET: Duration = Duration::from_secs(2);

/// Maximum wait for aborted turn tasks to drop their heartbeats before writing final rows.
const ABORT_SETTLE_BUDGET: Duration = Duration::from_millis(500);

/// Metadata needed to settle a turn in PostgreSQL if the server stops before it finishes.
#[derive(Debug, Clone)]
pub(crate) struct TrackedTurnMeta {
    /// Store used to update the turn's `AIRun` and `AIConversationMessage`.
    pub(crate) store: AskAiStore,
    /// `AIRun._id` of the turn.
    pub(crate) ai_run_id: Uuid,
    /// `AIConversationMessage._id` of the assistant placeholder message.
    pub(crate) assistant_message_id: Uuid,
}

/// Outcome of draining in-flight Ask AI turns during graceful shutdown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TurnDrainReport {
    /// How many turns were in flight when drain began.
    pub awaited: usize,
    /// How many of those turns completed within the wait budget.
    pub finished: usize,
    /// How many turns outlived the wait budget and were aborted and marked interrupted.
    pub interrupted: usize,
}

struct ActiveEntry {
    meta: TrackedTurnMeta,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct TrackerInner {
    next_id: u64,
    active: HashMap<u64, ActiveEntry>,
}

/// Registry of background Ask AI turns running in one process (or an isolated test instance).
#[derive(Default)]
pub(crate) struct ActiveTurnTracker {
    inner: Mutex<TrackerInner>,
    idle_notify: Notify,
}

impl std::fmt::Debug for ActiveTurnTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActiveTurnTracker")
            .field("active", &self.active_count())
            .finish()
    }
}

struct RemovalGuard {
    tracker: Arc<ActiveTurnTracker>,
    id: u64,
}

impl Drop for RemovalGuard {
    fn drop(&mut self) {
        let now_empty = {
            let mut inner = self.tracker.inner.lock();
            inner.active.remove(&self.id);
            inner.active.is_empty()
        };
        if now_empty {
            self.tracker.idle_notify.notify_waiters();
        }
    }
}

impl ActiveTurnTracker {
    /// Creates an empty tracker.
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Number of Ask AI turns currently in flight.
    pub(crate) fn active_count(&self) -> usize {
        self.inner.lock().active.len()
    }

    /// Spawns a background Ask AI turn and tracks it until it completes or is aborted on drain.
    pub(crate) fn spawn(
        self: &Arc<Self>,
        meta: TrackedTurnMeta,
        future: impl Future<Output = ()> + Send + 'static,
    ) {
        let mut inner = self.inner.lock();
        let id = inner.next_id;
        inner.next_id = inner.next_id.wrapping_add(1);
        let guard = RemovalGuard {
            tracker: Arc::clone(self),
            id,
        };
        let handle = ou_runtime::requests::spawn(async move {
            let _guard = guard;
            future.await;
        });
        inner.active.insert(id, ActiveEntry { meta, handle });
    }

    /// Waits for active turns up to `budget` (holding back a few seconds to finalize any that do
    /// not finish), then aborts remaining turns and marks their runs `Stale` and messages `Error`
    /// so users can ask again immediately after a server restart.
    pub(crate) async fn drain(&self, budget: Duration) -> TurnDrainReport {
        let awaited = self.active_count();
        if awaited == 0 {
            return TurnDrainReport::default();
        }

        let finalize_reserve = INTERRUPTED_FINALIZE_RESERVE.min(budget / 3);
        let wait_budget = budget.saturating_sub(finalize_reserve);
        let wait_deadline = Instant::now() + wait_budget;

        loop {
            let notified = self.idle_notify.notified();
            if self.inner.lock().active.is_empty() {
                break;
            }
            let remaining = wait_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            if tokio::time::timeout(remaining, notified).await.is_err() {
                break;
            }
        }

        let remaining_entries: Vec<ActiveEntry> = {
            let mut inner = self.inner.lock();
            inner.active.drain().map(|(_, entry)| entry).collect()
        };
        let interrupted = remaining_entries.len();
        let finished = awaited.saturating_sub(interrupted);
        if interrupted == 0 {
            return TurnDrainReport {
                awaited,
                finished,
                interrupted: 0,
            };
        }

        let mut handles = Vec::with_capacity(interrupted);
        let mut metas = Vec::with_capacity(interrupted);
        for entry in remaining_entries {
            entry.handle.abort();
            handles.push(entry.handle);
            metas.push(entry.meta);
        }

        // Wait briefly for aborted tasks to drop their heartbeats before writing final rows.
        let settle_deadline = Instant::now() + ABORT_SETTLE_BUDGET;
        for handle in handles {
            let remaining = settle_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let _ = tokio::time::timeout(remaining, handle).await;
        }

        let finalize_budget = finalize_reserve.max(MIN_FINALIZE_BUDGET);
        let finalize_deadline = Instant::now() + finalize_budget;
        for meta in metas {
            let remaining = finalize_deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                tracing::warn!(
                    ai_run_id = %meta.ai_run_id,
                    "graceful shutdown: timed out finalizing interrupted Ask AI turn"
                );
                continue;
            }
            match tokio::time::timeout(
                remaining,
                meta.store.interrupt_for_restart(
                    meta.ai_run_id,
                    meta.assistant_message_id,
                    STALE_RUN_MESSAGE,
                    INTERRUPTED_FOR_RESTART_MESSAGE,
                ),
            )
            .await
            {
                Ok(Ok(_)) => {}
                Ok(Err(error)) => {
                    tracing::warn!(
                        ai_run_id = %meta.ai_run_id,
                        "graceful shutdown: failed to mark interrupted Ask AI turn: {error}"
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        ai_run_id = %meta.ai_run_id,
                        "graceful shutdown: timed out marking interrupted Ask AI turn"
                    );
                }
            }
        }

        TurnDrainReport {
            awaited,
            finished,
            interrupted,
        }
    }
}

static ACTIVE_TURNS: LazyLock<Arc<ActiveTurnTracker>> = LazyLock::new(ActiveTurnTracker::new);

/// Spawns a background Ask AI turn on the process-wide shutdown tracker.
pub(crate) fn spawn_tracked_turn(
    meta: TrackedTurnMeta,
    future: impl Future<Output = ()> + Send + 'static,
) {
    ACTIVE_TURNS.spawn(meta, future);
}

/// Drains all in-flight Ask AI turns on graceful shutdown within `budget`, interrupting and
/// settling any that outlive the wait budget so users can ask again right away.
pub async fn drain_active_turns(budget: Duration) -> TurnDrainReport {
    ACTIVE_TURNS.drain(budget).await
}
