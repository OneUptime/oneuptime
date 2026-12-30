//! The production reviews a server works on, each behind the job that began it.
//!
//! A review waits for the answers of a model for as long as the model's provider gives it, which may
//! be an hour each. It holds up no other meanwhile: the job only begins those that are due, and a
//! project that has as many at work as it may leaves the rest of the room to the others.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_runtime::keyed_limiter::{KeyedLimiter, KeyedLimits, KeyedSlot};
use ou_runtime::on_their_way::OnTheirWay;
use tokio::sync::Mutex;

use super::queue::{ProductionReviewQueue, ReviewRun};
use crate::run_queue::Heartbeat;

/// How many reviews a server works on at once, and how many of them for one project. None waits
/// here for a place: it stays in the queue, where another server may take it.
const PLACES: KeyedLimits = KeyedLimits {
    max_running: 50,
    max_running_per_key: 5,
    max_waiting: 0,
    max_waiting_per_key: 0,
    max_wait: Duration::ZERO,
};

/// Their places at the database. One is kept for what is sent, which none of them is: four read at
/// the same time, while the others wait for their model.
const PLACES_AT_THE_DATABASE: usize = 5;

/// How often a review says that it is worked on.
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);

/// The reviews at work here.
#[derive(Debug)]
pub(super) struct ReviewsAtWork {
    behind: OnTheirWay<()>,
    places: Arc<KeyedLimiter>,
    /// Held while a review is claimed: the place it is claimed for stays free until it takes it.
    claiming: Mutex<()>,
}

/// A review claimed for this server. While this is held, it says that it is worked on, and has its
/// place.
#[derive(Debug)]
pub(super) struct ClaimedReview {
    pub(super) run: ReviewRun,
    _heartbeat: Heartbeat,
    _place: Option<KeyedSlot>,
}

impl ReviewsAtWork {
    pub(super) fn new() -> Self {
        Self {
            behind: OnTheirWay::new(1, PLACES_AT_THE_DATABASE),
            places: KeyedLimiter::new(PLACES),
            claiming: Mutex::new(()),
        }
    }

    /// Claims the next review of `queue` that is due and has room here.
    pub(super) async fn claim(
        &self,
        queue: &ProductionReviewQueue,
    ) -> Result<Option<ClaimedReview>, sqlx::Error> {
        let _claiming = self.claiming.lock().await;
        if self.places.running() >= PLACES.max_running {
            return Ok(None);
        }
        let claimed = queue
            .claim_due(Utc::now(), &self.places.full_keys())
            .await?;
        Ok(claimed.map(|run| ClaimedReview {
            _heartbeat: queue.keep_alive(&run, HEARTBEAT_INTERVAL),
            _place: self.places.try_acquire(&run.project_id.to_string()),
            run,
        }))
    }

    /// Does `work`, that of a claimed review, behind whoever asks for it.
    pub(super) fn begin(&self, work: impl Future<Output = ()> + Send + 'static) {
        self.behind.start_after_sent(work);
    }

    /// Waits until none is at work any more.
    pub(super) async fn finish(&self) {
        self.behind.finish().await;
    }
}
