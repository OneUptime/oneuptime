//! The time the jobs read, as Node's `OneUptimeDate.getCurrentDate()` gives
//! it: a JavaScript `Date`, to the millisecond. A test hands the jobs a clock
//! of its own.

use chrono::{DateTime, DurationRound, TimeDelta, Utc};
use std::fmt;

/// Where a job reads the time from.
pub trait JobClock: Send + Sync + fmt::Debug {
    /// The time now.
    fn now(&self) -> DateTime<Utc>;
}

/// The system's clock, to the millisecond, as a JavaScript `Date` holds it.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl JobClock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        to_millisecond(Utc::now())
    }
}

/// `at` to the millisecond below, as `new Date(at)` keeps it.
pub fn to_millisecond(at: DateTime<Utc>) -> DateTime<Utc> {
    at.duration_trunc(TimeDelta::milliseconds(1)).unwrap_or(at)
}

/// `at` as JavaScript's `Date.prototype.toISOString` writes it:
/// `2026-12-14T08:00:00.000Z`.
pub fn to_iso_string(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}
