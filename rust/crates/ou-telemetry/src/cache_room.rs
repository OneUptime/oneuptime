//! How much of the cache that all projects share this server fills for one of them.
//!
//! Valkey keeps what it is given until its time is over, and once it is full no project's
//! telemetry is taken. So what is kept there for long, and as often as a sender chooses, is
//! counted here: a project has so many bytes, and all of them together. What does not fit is
//! kept for a shorter time, or not at all.

use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasher, RandomState};
use std::time::{Duration, Instant};

/// What the cache takes for an entry beside its key and its value.
const BYTES_OF_AN_ENTRY: usize = 100;

/// What is kept for one length of time, counted for as long.
#[derive(Debug)]
struct Kept {
    time: Duration,
    began: Instant,
    /// The bytes of each entry, by the digest of its key.
    entries: HashMap<u64, usize>,
    bytes: usize,
    bytes_of_projects: HashMap<String, usize>,
    /// The projects there was no room for.
    refused: HashSet<String>,
}

impl Kept {
    fn new(time: Duration, began: Instant) -> Self {
        Self {
            time,
            began,
            entries: HashMap::new(),
            bytes: 0,
            bytes_of_projects: HashMap::new(),
            refused: HashSet::new(),
        }
    }
}

/// The room for one kind of entries.
#[derive(Debug)]
pub(crate) struct CacheRoom {
    what: &'static str,
    of_a_project: usize,
    of_all: usize,
    kept: Mutex<Vec<Kept>>,
    digests: RandomState,
}

impl CacheRoom {
    /// Room for `of_a_project` bytes of each project, and for `of_all` of all of them, that are
    /// kept for the first of `times`; and for as much again for each of the others. `what` they
    /// are is for the log.
    pub(crate) fn new(
        what: &'static str,
        of_a_project: usize,
        of_all: usize,
        times: &[Duration],
    ) -> Self {
        let now = Instant::now();
        Self {
            what,
            of_a_project,
            of_all,
            kept: Mutex::new(times.iter().map(|time| Kept::new(*time, now)).collect()),
            digests: RandomState::new(),
        }
    }

    /// How long the cache is to keep `value` under `key`, which no other project has; none when
    /// there is no room for it. What is kept again is counted once.
    pub(crate) fn time_for(
        &self,
        project_id: &str,
        key: &str,
        value: &str,
        now: Instant,
    ) -> Option<Duration> {
        let entry = self.digests.hash_one(key);
        let bytes = BYTES_OF_AN_ENTRY + key.len() + value.len();
        let mut all = self.kept.lock();
        for kept in all.iter_mut() {
            if now.saturating_duration_since(kept.began) >= kept.time {
                *kept = Kept::new(kept.time, now);
            }
            let before = kept.entries.get(&entry).copied().unwrap_or(0);
            let of_project = kept.bytes_of_projects.get(project_id).copied();
            let of_project = of_project.unwrap_or(0) + bytes - before;
            let of_all = kept.bytes + bytes - before;
            if of_project > self.of_a_project || of_all > self.of_all {
                continue;
            }
            kept.entries.insert(entry, bytes);
            kept.bytes = of_all;
            kept.bytes_of_projects
                .insert(project_id.to_string(), of_project);
            return Some(kept.time);
        }
        let last = all.last_mut()?;
        if last.refused.insert(project_id.to_string()) {
            tracing::warn!(
                project_id,
                "The cache that all projects share has no room for more {} of this project for now",
                self.what
            );
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);
    const HOUR: Duration = Duration::from_secs(60 * 60);

    /// Room for four of [`entry`] of a project, and for ten in all.
    fn room() -> CacheRoom {
        CacheRoom::new("names", 4_000, 10_000, &[DAY, HOUR])
    }

    /// A value that takes a thousand bytes, with a key of one letter.
    fn entry() -> String {
        "n".repeat(1_000 - BYTES_OF_AN_ENTRY - 1)
    }

    #[test]
    fn what_has_no_room_for_a_day_is_kept_for_an_hour_while_there_is_room() {
        let (room, entry, began) = (room(), entry(), Instant::now());
        let time = |key: &str, now| room.time_for("project", key, &entry, now);
        for key in ["1", "2", "3", "4"] {
            assert_eq!(time(key, began), Some(DAY), "{key}");
        }
        for key in ["5", "6", "7", "8"] {
            assert_eq!(time(key, began), Some(HOUR), "{key}");
        }
        assert_eq!(time("9", began), None);
        // Another project has its own.
        assert_eq!(room.time_for("another", "A", &entry, began), Some(DAY));
        // What is kept again takes no more.
        assert_eq!(time("1", began), Some(DAY));
        assert_eq!(time("8", began), Some(HOUR));

        assert_eq!(time("9", began + HOUR), Some(HOUR));
        assert_eq!(time("9", began + DAY), Some(DAY));
    }

    #[test]
    fn what_grows_takes_what_it_grows_by() {
        let (room, entry, now) = (room(), entry(), Instant::now());
        let time = |key: &str, value: &str| room.time_for("project", key, value, now);
        assert_eq!(time("1", ""), Some(DAY));
        assert_eq!(time("1", &entry.repeat(3)), Some(DAY));
        assert_eq!(time("2", &entry), Some(DAY));
        assert_eq!(time("3", &entry), Some(HOUR));
        // And gives back what it is smaller by.
        assert_eq!(time("1", &entry), Some(DAY));
        assert_eq!(time("3", &entry), Some(DAY));
    }

    #[test]
    fn all_projects_together_have_so_much() {
        let (room, entry, now) = (room(), entry(), Instant::now());
        let projects = ('A'..='Z').map(String::from);
        let times: Vec<_> = projects
            .map(|project| room.time_for(&project, &project, &entry, now))
            .collect();
        for (time, projects) in [(Some(DAY), 10), (Some(HOUR), 10), (None, 6)] {
            let those = times.iter().filter(|kept_for| **kept_for == time);
            assert_eq!(those.count(), projects, "{time:?}");
        }
    }
}
