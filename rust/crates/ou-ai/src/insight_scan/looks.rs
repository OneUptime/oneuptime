//! Which of a project's looks are due on a scan (Node's `InsightScanSchedule` looks).
//!
//! A look that runs less often than every scan - a telemetry lane's hourly look - is claimed
//! once a period for each project, by the first scan of the project in the period, wherever the
//! project sits in the list. The claim lives in the cache; without one, the clock decides: a
//! look runs on the scan's first tick of its period, the run's start deciding alike for every
//! project the run reaches.

use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::AtomicCacheBackend;
use uuid::Uuid;

/// How often the scan runs, in minutes (`INSIGHT_SCAN_EVERY_MINUTES`).
pub const INSIGHT_SCAN_EVERY_MINUTES: i64 = 15;

/// The cache namespace of the scan's claims (`INSIGHT_SCAN_SCHEDULE_NAMESPACE`).
pub const INSIGHT_SCAN_SCHEDULE_NAMESPACE: &str = "ai-insight-scan";

/// When a look runs (`InsightLookSchedule`): every `every_minutes`, `offset_minutes` into the
/// period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct LookSchedule {
    /// The period.
    pub every_minutes: i64,
    /// How far into the period it falls.
    pub offset_minutes: i64,
}

fn minutes_since_epoch(at: DateTime<Utc>) -> i64 {
    at.timestamp_millis().div_euclid(60_000)
}

impl LookSchedule {
    /// A lane's look (`getLaneLook`): every `minutes`, on the hour's start.
    pub const fn every(minutes: i64) -> Self {
        Self {
            every_minutes: minutes,
            offset_minutes: 0,
        }
    }

    /// Whether it runs on every scan: its period is no longer than the scan's own
    /// (`isLookOnEveryScan`).
    pub const fn is_on_every_scan(&self) -> bool {
        self.every_minutes <= INSIGHT_SCAN_EVERY_MINUTES
    }

    /// Which of its periods `at` falls in, counted from the epoch (`getLookPeriod`).
    pub fn period(&self, at: DateTime<Utc>) -> i64 {
        (minutes_since_epoch(at) - self.offset_minutes).div_euclid(self.every_minutes.max(1))
    }

    /// The clock's answer, without a cache: whether a scan at `at` is the first of the look's
    /// period - in its first [`INSIGHT_SCAN_EVERY_MINUTES`] (`isLookTick`).
    pub fn is_tick(&self, at: DateTime<Utc>) -> bool {
        if self.is_on_every_scan() {
            return true;
        }
        let into = (minutes_since_epoch(at) - self.offset_minutes).rem_euclid(self.every_minutes);
        into < INSIGHT_SCAN_EVERY_MINUTES
    }

    /// Looks with the same schedule are one claim (`getLookKey`).
    pub fn key(&self) -> String {
        format!("every-{}-at-{}", self.every_minutes, self.offset_minutes)
    }
}

/// Claims the look's current period for the project (`claimLook`): true for the first scan of
/// the project in the period, false for every later one. Without a cache - or one that cannot
/// answer - the clock decides at `fallback_at`, the start of the scan's run.
pub async fn claim_look(
    cache: Option<&dyn AtomicCacheBackend>,
    project_id: Uuid,
    look: LookSchedule,
    at: DateTime<Utc>,
    fallback_at: DateTime<Utc>,
) -> bool {
    if look.is_on_every_scan() {
        return true;
    }
    let Some(cache) = cache else {
        return look.is_tick(fallback_at);
    };
    let key = format!(
        "{INSIGHT_SCAN_SCHEDULE_NAMESPACE}-look-{project_id}-{}-{}",
        look.key(),
        look.period(at)
    );
    // Kept past its period: the period's later scans find it.
    let ttl = Duration::from_secs(u64::try_from(look.every_minutes * 60 * 2).unwrap_or(7200));
    match cache.set_if_absent(&key, "1".to_string(), ttl).await {
        Ok(claimed) => claimed,
        Err(error) => {
            tracing::debug!(
                project_id = %project_id,
                error = %error,
                "AI Insights: could not claim a look, the clock decides"
            );
            look.is_tick(fallback_at)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn an_hourly_look_is_due_once_an_hour_and_a_15_minute_one_every_scan() {
        let hourly = LookSchedule::every(60);
        assert!(!hourly.is_on_every_scan());
        assert!(hourly.is_tick(at("2026-12-18T10:00:00Z")));
        assert!(hourly.is_tick(at("2026-12-18T10:14:59Z")));
        assert!(!hourly.is_tick(at("2026-12-18T10:15:00Z")));
        assert_eq!(
            hourly.period(at("2026-12-18T10:59:00Z")),
            hourly.period(at("2026-12-18T10:00:00Z"))
        );
        assert_ne!(
            hourly.period(at("2026-12-18T11:00:00Z")),
            hourly.period(at("2026-12-18T10:00:00Z"))
        );
        assert_eq!(hourly.key(), "every-60-at-0");
        let every_scan = LookSchedule::every(15);
        assert!(every_scan.is_on_every_scan());
        assert!(every_scan.is_tick(at("2026-12-18T10:37:00Z")));
    }

    #[tokio::test]
    async fn without_a_cache_the_clock_decides() {
        let project = Uuid::from_u128(7);
        let hourly = LookSchedule::every(60);
        let now = at("2026-12-18T10:40:00Z");
        assert!(claim_look(None, project, hourly, now, at("2026-12-18T10:05:00Z")).await);
        assert!(!claim_look(None, project, hourly, now, at("2026-12-18T10:20:00Z")).await);
        assert!(claim_look(None, project, LookSchedule::every(15), now, now).await);
    }
}
