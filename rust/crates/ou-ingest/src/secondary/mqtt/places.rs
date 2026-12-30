//! How many clients the server holds over MQTT: TCP and WebSocket have `MQTT_MAX_CONNECTIONS`
//! places each. They are for clients that have signed in. A connection whose client has not has a
//! place of another kind, of which there are as many: one that never signs in takes no device's.

use super::lines_per_minute::LinesPerMinute;
use ou_runtime::app_metrics::telemetry_ingest::MQTT_ACTIVE_CONNECTIONS;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

/// The places of one way in.
#[derive(Debug)]
pub(super) struct Places {
    /// The way in, as the log names it.
    way: &'static str,
    /// How many there are of each kind.
    max: usize,
    signing_in: Arc<AtomicUsize>,
    signed_in: Arc<AtomicUsize>,
    refusals: LinesPerMinute,
}

/// A place, taken until this is dropped.
#[derive(Debug)]
pub(super) struct Place {
    taken: Arc<AtomicUsize>,
    is_signed_in: bool,
}

impl Places {
    pub(super) fn new(way: &'static str, max: usize) -> Self {
        Self {
            way,
            max: max.max(1),
            signing_in: Arc::default(),
            signed_in: Arc::default(),
            refusals: LinesPerMinute::default(),
        }
    }

    /// How many clients have signed in and are connected.
    #[cfg(any(test, feature = "testkit"))]
    pub(super) fn count_signed_in(&self) -> usize {
        self.signed_in.load(Ordering::SeqCst)
    }

    /// A place for a connection until its client has signed in. `None` when there is none left.
    pub(super) fn to_sign_in(&self) -> Option<Place> {
        self.claim(&self.signing_in, self.max, false)
    }

    /// A place for a client that has signed in. `None` when there is none left, unless the client
    /// `replaces` an older session: the place of that one is free in a moment.
    pub(super) fn signed_in(&self, replaces: bool) -> Option<Place> {
        let max = if replaces { usize::MAX } else { self.max };
        self.claim(&self.signed_in, max, true)
    }

    fn claim(&self, taken: &Arc<AtomicUsize>, max: usize, is_signed_in: bool) -> Option<Place> {
        let one_more = |count: usize| (count < max).then_some(count + 1);
        let claimed = taken.try_update(Ordering::SeqCst, Ordering::SeqCst, one_more);
        if claimed.is_err() {
            self.say_refused(is_signed_in);
            return None;
        }
        if is_signed_in {
            MQTT_ACTIVE_CONNECTIONS.add(1.0, &[]);
        }
        Some(Place {
            taken: Arc::clone(taken),
            is_signed_in,
        })
    }

    fn say_refused(&self, has_signed_in: bool) {
        if self.refusals.count_one() > 1 {
            return;
        }
        let Self { way, max, .. } = self;
        let as_many = if has_signed_in {
            "are connected"
        } else {
            "are signing in"
        };
        tracing::warn!(
            "MQTT: clients are refused over {way}, as {max} {as_many}. MQTT_MAX_CONNECTIONS sets how many can be."
        );
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        self.taken.fetch_sub(1, Ordering::SeqCst);
        if self.is_signed_in {
            MQTT_ACTIVE_CONNECTIONS.add(-1.0, &[]);
        }
    }
}
