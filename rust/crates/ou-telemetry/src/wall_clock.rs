//! The wall clock the counters Node keeps on Valkey go by (`Date.now()`):
//! the minute a key's requests are counted in, the day a budget is spent in.

use std::fmt;
#[cfg(any(test, feature = "testkit"))]
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// What time it is, in milliseconds since the Unix epoch (`Date.now()`).
pub trait WallClock: Send + Sync + fmt::Debug {
    /// Milliseconds since the Unix epoch, now.
    fn now_ms(&self) -> u64;
}

/// The system's clock: the one every counter goes by outside tests.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemWallClock;

impl WallClock for SystemWallClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |since| {
                u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
            })
    }
}

/// A clock that says the time it is set to, for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct ManualWallClock {
    now_ms: AtomicU64,
}

#[cfg(any(test, feature = "testkit"))]
impl ManualWallClock {
    /// A clock that says `now_ms`.
    pub fn at(now_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
        }
    }

    /// Sets the clock to `now_ms`.
    pub fn set(&self, now_ms: u64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }
}

#[cfg(any(test, feature = "testkit"))]
impl WallClock for ManualWallClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}
