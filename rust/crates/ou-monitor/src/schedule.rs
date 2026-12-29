//! When a monitor is next handed to a probe, a minute from now where its interval cannot be read
//! (`MonitorProbeService.resolveNextPingAt`), and the schedules that a probe API process has
//! already read (`MonitorProbeSchedules`), so a claim writes each claimed row's next run in its
//! own statement.

use chrono::{DateTime, Utc};
use ou_model_hooks::monitoring_interval::{next_probe_check_after, next_probe_checks_after};
use parking_lot::Mutex;
use std::collections::BTreeSet;
use uuid::Uuid;

/// At most this many schedules are kept as known, and as unreadable (`MAX_KNOWN_SCHEDULES`).
pub const MAX_KNOWN_SCHEDULES: usize = 1000;

/// When a claimed monitor is next due, and whether its schedule could be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScheduledRun {
    /// The next time it is handed out.
    pub next_ping_at: DateTime<Utc>,
    /// `false` when its schedule could not be read and the fallback was used.
    pub readable: bool,
}

/// The next run of a monitor with this `monitoringInterval`, or `fallback` where it has none, and
/// where it has one that cannot be read.
pub fn resolve_next_ping_at(
    (monitor_id, monitoring_interval): (Uuid, Option<&str>),
    now: DateTime<Utc>,
    fallback: DateTime<Utc>,
) -> ScheduledRun {
    let interval = monitoring_interval.filter(|interval| !interval.is_empty());
    let next = interval.and_then(|interval| next_probe_check_after(monitor_id, interval, now));
    ScheduledRun {
        next_ping_at: next.unwrap_or(fallback),
        readable: next.is_some() || interval.is_none(),
    }
}

/// The next runs of the schedules a process has read, as the claim's statement takes them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct NextRuns {
    pub intervals: Vec<String>,
    /// How many next runs each has: one for each minute that a monitor may have as its own.
    pub minutes: Vec<i32>,
    /// Where those of each begin in `next_ping_ats`, counted from one as PostgreSQL does.
    pub begin_at: Vec<i32>,
    pub next_ping_ats: Vec<DateTime<Utc>>,
}

/// The schedules this process has read (`MonitorProbeSchedules`): the readable
/// ones go into the claim's statement, so a monitor on one of them has its next
/// run written as it is claimed; the unreadable ones are not read again.
#[derive(Debug, Default)]
pub struct MonitorProbeSchedules {
    known: Mutex<BTreeSet<String>>,
    unreadable: Mutex<BTreeSet<String>>,
}

impl MonitorProbeSchedules {
    /// No schedules read yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// The next runs after `now` of the known schedules (`knownSchedules`).
    pub fn known_schedules(&self, now: DateTime<Utc>) -> NextRuns {
        let known: Vec<String> = self.known.lock().iter().cloned().collect();
        let mut next = NextRuns::default();
        for interval in known {
            let Some(runs) = next_probe_checks_after(&interval, now) else {
                self.remember(&interval, false);
                continue;
            };
            next.begin_at.push(next.next_ping_ats.len() as i32 + 1);
            next.minutes.push(runs.len() as i32);
            next.next_ping_ats.extend(runs);
            next.intervals.push(interval);
        }
        next
    }

    /// The next run of a monitor with `monitoring_interval`, remembering whether that could be
    /// read (`nextRun`).
    pub fn next_run(
        &self,
        (monitor_id, monitoring_interval): (Uuid, &str),
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> ScheduledRun {
        let run = if self.unreadable.lock().contains(monitoring_interval) {
            ScheduledRun {
                next_ping_at: fallback,
                readable: false,
            }
        } else {
            resolve_next_ping_at((monitor_id, Some(monitoring_interval)), now, fallback)
        };
        self.remember(monitoring_interval, run.readable);
        run
    }

    fn remember(&self, monitoring_interval: &str, readable: bool) {
        if !readable {
            let mut unreadable = self.unreadable.lock();
            if unreadable.len() < MAX_KNOWN_SCHEDULES {
                unreadable.insert(monitoring_interval.to_string());
            }
            self.known.lock().remove(monitoring_interval);
            return;
        }
        let mut known = self.known.lock();
        if known.len() < MAX_KNOWN_SCHEDULES {
            known.insert(monitoring_interval.to_string());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use chrono::TimeZone;

    impl MonitorProbeSchedules {
        /// Whether `monitoring_interval` is one this process has read.
        fn is_known(&self, monitoring_interval: &str) -> bool {
            self.known.lock().contains(monitoring_interval)
        }
    }

    fn at(h: u32, m: u32, s: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 3, 4, h, m, s)
            .single()
            .unwrap_or_default()
    }

    /// A monitor that is checked three minutes after its cron says.
    const MONITOR: Uuid = Uuid::from_u128(3);

    #[test]
    fn resolves_the_next_ping_as_node_does() {
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        assert_eq!(
            resolve_next_ping_at((MONITOR, Some("*/5 * * * *")), now, fallback),
            ScheduledRun {
                next_ping_at: at(10, 3, 0),
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at((MONITOR, Some("Every hour")), now, fallback),
            ScheduledRun {
                next_ping_at: at(10, 3, 0),
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at((MONITOR, Some("whenever")), now, fallback),
            ScheduledRun {
                next_ping_at: fallback,
                readable: false
            }
        );
        assert_eq!(
            resolve_next_ping_at((MONITOR, None), now, fallback),
            ScheduledRun {
                next_ping_at: fallback,
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at((MONITOR, Some("")), now, fallback).next_ping_at,
            fallback
        );
    }

    #[test]
    fn remembers_the_schedules_it_read() {
        let schedules = MonitorProbeSchedules::new();
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        assert_eq!(schedules.known_schedules(now), NextRuns::default());

        for interval in ["*/2 * * * *", "0 9 * * *"] {
            let run = schedules.next_run((MONITOR, interval), now, fallback);
            assert!(run.readable);
            assert!(schedules.is_known(interval));
        }

        let sometimes = (MONITOR, "sometimes");
        let unreadable = schedules.next_run(sometimes, now, fallback);
        assert!(!unreadable.readable);
        // Read once, never again: the second answer is the fallback.
        assert_eq!(schedules.next_run(sometimes, now, fallback), unreadable);
        assert!(!schedules.is_known("sometimes"));

        // Nine o'clock is the same for every monitor; every two minutes has two halves.
        let tomorrow_at_nine = at(9, 0, 0) + chrono::Duration::days(1);
        assert_eq!(
            schedules.known_schedules(now),
            NextRuns {
                intervals: ["*/2 * * * *", "0 9 * * *"].map(String::from).to_vec(),
                minutes: vec![2, 1],
                begin_at: vec![1, 3],
                next_ping_ats: vec![at(10, 4, 0), at(10, 3, 0), tomorrow_at_nine],
            }
        );
    }

    #[test]
    fn keeps_at_most_the_cap() {
        let schedules = MonitorProbeSchedules::new();
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        for minute in 0..60 {
            for hour in 0..17 {
                for interval in [
                    format!("{minute} {hour} * * *"),
                    format!("never {minute} {hour}"),
                ] {
                    schedules.next_run((MONITOR, &interval), now, fallback);
                }
            }
        }
        assert_eq!(schedules.known.lock().len(), MAX_KNOWN_SCHEDULES);
        assert_eq!(schedules.unreadable.lock().len(), MAX_KNOWN_SCHEDULES);
    }
}
