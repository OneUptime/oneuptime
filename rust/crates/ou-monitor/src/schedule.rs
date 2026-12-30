//! When a monitor is next handed to a probe, a minute from now where its interval cannot be read
//! (`MonitorProbeService.resolveNextPingAt`), and the schedules that a probe API process has
//! already read (`MonitorProbeSchedules`), so a claim writes each claimed row's next run in its
//! own statement.

use chrono::{DateTime, Utc};
use ou_model_hooks::monitoring_interval::next_check_after;
use parking_lot::Mutex;
use std::collections::BTreeSet;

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
    monitoring_interval: Option<&str>,
    now: DateTime<Utc>,
    fallback: DateTime<Utc>,
) -> ScheduledRun {
    let interval = monitoring_interval.filter(|interval| !interval.is_empty());
    let next = interval.and_then(|interval| next_check_after(interval, now));
    ScheduledRun {
        next_ping_at: next.unwrap_or(fallback),
        readable: next.is_some() || interval.is_none(),
    }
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

    /// Each known schedule with its next run (`knownSchedules`).
    pub fn known_schedules(
        &self,
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> Vec<(String, DateTime<Utc>)> {
        let known: Vec<String> = self.known.lock().iter().cloned().collect();
        known
            .into_iter()
            .filter_map(|interval| {
                let run = self.next_run(&interval, now, fallback);
                run.readable.then_some((interval, run.next_ping_at))
            })
            .collect()
    }

    /// The next run of `monitoring_interval`, remembering whether it could be read (`nextRun`).
    pub fn next_run(
        &self,
        monitoring_interval: &str,
        now: DateTime<Utc>,
        fallback: DateTime<Utc>,
    ) -> ScheduledRun {
        let run = if self.unreadable.lock().contains(monitoring_interval) {
            ScheduledRun {
                next_ping_at: fallback,
                readable: false,
            }
        } else {
            resolve_next_ping_at(Some(monitoring_interval), now, fallback)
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

    #[test]
    fn resolves_the_next_ping_as_node_does() {
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        assert_eq!(
            resolve_next_ping_at(Some("*/5 * * * *"), now, fallback),
            ScheduledRun {
                next_ping_at: at(10, 5, 0),
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at(Some("Every hour"), now, fallback),
            ScheduledRun {
                next_ping_at: at(11, 0, 0),
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at(Some("whenever"), now, fallback),
            ScheduledRun {
                next_ping_at: fallback,
                readable: false
            }
        );
        assert_eq!(
            resolve_next_ping_at(None, now, fallback),
            ScheduledRun {
                next_ping_at: fallback,
                readable: true
            }
        );
        assert_eq!(
            resolve_next_ping_at(Some(""), now, fallback).next_ping_at,
            fallback
        );
    }

    #[test]
    fn remembers_the_schedules_it_read() {
        let schedules = MonitorProbeSchedules::new();
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        assert!(schedules.known_schedules(now, fallback).is_empty());

        let run = schedules.next_run("*/10 * * * *", now, fallback);
        assert!(run.readable);
        assert!(schedules.is_known("*/10 * * * *"));

        let unreadable = schedules.next_run("sometimes", now, fallback);
        assert!(!unreadable.readable);
        // Read once, never again: the second answer is the fallback.
        assert_eq!(schedules.next_run("sometimes", now, fallback), unreadable);
        assert!(!schedules.is_known("sometimes"));

        assert_eq!(
            schedules.known_schedules(now, fallback),
            vec![("*/10 * * * *".to_string(), at(10, 10, 0))]
        );
    }

    #[test]
    fn keeps_at_most_the_cap() {
        let schedules = MonitorProbeSchedules::new();
        let now = at(10, 2, 30);
        let fallback = at(10, 3, 30);
        for minute in 0..60 {
            for hour in 0..17 {
                schedules.next_run(&format!("{minute} {hour} * * *"), now, fallback);
                schedules.next_run(&format!("never {minute} {hour}"), now, fallback);
            }
        }
        assert_eq!(schedules.known.lock().len(), MAX_KNOWN_SCHEDULES);
        assert_eq!(schedules.unreadable.lock().len(), MAX_KNOWN_SCHEDULES);
    }
}
