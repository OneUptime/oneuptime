//! How long each person was on call in a range, added up from their stints as these are read
//! (Node's `OnCallTimeByUser.ts` and `OnCallTimeInRange.ts`).

use super::{merge_intervals, TimeLogStint, UtcInterval};
use chrono::{DateTime, SubsecRound, Utc};
use std::collections::HashMap;

/// How many of a person's stretches are held before they are merged: years of a large project
/// are millions of stints.
const HELD_BEFORE_MERGING: usize = 1_000;

/// Each person's whole minutes on call in a range.
///
/// Each stint is cut to the range, and one still going on is counted up to now. A person's
/// stretches are merged where they overlap or touch, each is rounded down to the minute, and
/// then they are added up. Times are read to the millisecond, as a JavaScript date holds them.
///
/// A stint counts that starts before the range ends, and ends after it starts or is still going
/// on. Everybody with one is listed, with no whole minute too.
#[derive(Debug)]
pub struct OnCallTimeTally {
    range: UtcInterval,
    now: DateTime<Utc>,
    people: HashMap<String, PersonsTime>,
}

#[derive(Debug)]
struct PersonsTime {
    /// When their first stint started, in milliseconds, and its id.
    first_stint: (i64, String),
    stretches: Vec<UtcInterval>,
    /// They are merged once there are more of them than this.
    merged_past: usize,
}

impl OnCallTimeTally {
    /// Nobody's time yet, in `range`, with `now` for each stint still going on.
    pub fn new(range: UtcInterval, now: DateTime<Utc>) -> Self {
        Self {
            range,
            now,
            people: HashMap::new(),
        }
    }

    /// Counts the stint `id`: whose it is, when it started, and when it ended unless it still
    /// goes on. The stints may come in any order.
    pub fn add(&mut self, id: &str, (person, starts_at, ends_at): &TimeLogStint) {
        let (from, until) = self.range;
        if person.is_empty() || *starts_at >= until || ends_at.is_some_and(|end| end <= from) {
            return;
        }
        let stint = (starts_at.timestamp_millis(), id.to_lowercase());
        let time = self
            .people
            .entry(person.to_lowercase())
            .or_insert_with(|| PersonsTime {
                first_stint: stint.clone(),
                stretches: Vec::new(),
                merged_past: HELD_BEFORE_MERGING,
            });
        if stint < time.first_stint {
            time.first_stint = stint;
        }
        let start = (*starts_at).max(from).trunc_subsecs(3);
        let end = ends_at.unwrap_or(self.now).min(until).trunc_subsecs(3);
        if end > start {
            time.stretches.push((start, end));
        }
        if time.stretches.len() > time.merged_past {
            time.stretches = merge_intervals(std::mem::take(&mut time.stretches));
            time.merged_past = HELD_BEFORE_MERGING.max(time.stretches.len() * 2);
        }
    }

    /// Each person, by their id in lower case, and their minutes: whoever's first stint is the
    /// earliest first and, of two that started at one moment, the one with the smaller id.
    pub fn minutes_by_person(self) -> Vec<(String, i64)> {
        let mut people: Vec<(String, PersonsTime)> = self.people.into_iter().collect();
        people.sort_unstable_by(|(_, a), (_, b)| a.first_stint.cmp(&b.first_stint));
        people
            .into_iter()
            .map(|(person, time)| {
                let minutes = merge_intervals(time.stretches)
                    .into_iter()
                    .map(|(start, end)| (end - start).num_milliseconds() / 60_000)
                    .sum();
                (person, minutes)
            })
            .collect()
    }
}
