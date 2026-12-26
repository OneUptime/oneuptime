//! Later readings of hours whose costs were sent. A Kubecost that reads its cloud's bill corrects
//! its prices with it a day and a half to two days after an hour, and later still with what
//! entered the bill late.

use super::engines::Engine;
use super::readings::check_hour;
use super::{
    collapse_by_identity, correction_fingerprint, map_allocation_to_row, CostShipper,
    KubernetesCostAllocationIngestRow, KubernetesCostEngineInfo, HOUR_MS,
};
use crate::health::CostCorrectionsHealth;
use chrono::DateTime;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::watch;
use tracing::{debug, info, warn};

/// How long after its end an hour is read again: when Kubecost's own pages count it as corrected,
/// shortly before Kubecost drops its figures by the hour, and once more for late entries.
const AGES_MS: [i64; 3] = [36 * HOUR_MS, 47 * HOUR_MS, LAST_AGE_MS];
const LAST_AGE_MS: i64 = 96 * HOUR_MS;

/// How long a Kubecost keeps figures by the hour, unless it is set otherwise.
const KEPT_BY_THE_HOUR_MS: i64 = 49 * HOUR_MS;

/// How long after the last age an hour that could not be read is still tried.
const GRACE_MS: i64 = 6 * HOUR_MS;

/// How many hours are read again at one look.
const READINGS_PER_LOOK: usize = 12;

/// An hour whose costs OneUptime has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SentHour {
    start: i64,
    end: i64,
    /// The address of the engine that priced it.
    engine: String,
    /// The fingerprint of the costs. Nobody knows it of an hour that an agent before this one sent.
    costs: Option<String>,
    /// Which of the ages it is read at next.
    next_age: usize,
}

impl SentHour {
    pub(super) fn new(engine: &str, start: i64, end: i64, costs: String) -> Self {
        Self {
            start,
            end,
            engine: engine.to_string(),
            costs: Some(costs),
            next_age: 0,
        }
    }
}

/// The hours that are read again, and what came of it.
#[derive(Debug, Default)]
pub(super) struct Corrections {
    /// The hours by their start.
    hours: BTreeMap<i64, SentHour>,
    /// The addresses of the engines that said that they reconcile their prices with a bill.
    reconciling: BTreeSet<String>,
    knows_earlier_hours: bool,
    corrected: u64,
    last_error: Option<String>,
}

impl Corrections {
    /// Keeps an hour that OneUptime has taken, to read it again. Only an engine that `reconciles`
    /// its prices with a bill will have something new to say.
    pub(super) fn keep(&mut self, hour: SentHour, reconciles: bool, now: i64) {
        if reconciles {
            self.reconciling.insert(hour.engine.clone());
        }
        // One that did say so may not do it every time it is asked.
        if !self.reconciling.contains(&hour.engine) {
            return;
        }
        if !self.knows_earlier_hours {
            self.knows_earlier_hours = true;
            self.keep_hours_before(&hour, now);
        }
        let next_age = AGES_MS.iter().filter(|age| **age < now - hour.end);
        let next_age = next_age.count();
        if next_age < AGES_MS.len() {
            self.hours.insert(hour.start, SentHour { next_age, ..hour });
        }
    }

    /// Keeps the hours of the last four days before `first`, which an agent before this one may
    /// have sent. Each is read at the age it last passed: that reading may have been missed.
    fn keep_hours_before(&mut self, first: &SentHour, now: i64) {
        let length = first.end - first.start;
        let mut end = first.start;
        while length > 0 && now - end <= LAST_AGE_MS {
            let start = end - length;
            self.hours.entry(start).or_insert_with(|| SentHour {
                start,
                end,
                engine: first.engine.clone(),
                costs: None,
                next_age: ages_passed(now - end).saturating_sub(1),
            });
            end = start;
        }
    }

    /// The hours to read now: first the ones that Kubecost may soon drop, then the older ones.
    /// Forgets those that could not be read for too long.
    fn due(&mut self, now: i64) -> Vec<SentHour> {
        self.hours
            .retain(|_, hour| now - hour.end <= LAST_AGE_MS + GRACE_MS);
        let is_due = |hour: &&SentHour| {
            let age = AGES_MS.get(hour.next_age);
            age.is_some_and(|age| now - hour.end >= *age)
        };
        let mut due: Vec<SentHour> = self.hours.values().filter(is_due).cloned().collect();
        due.sort_by_key(|hour| {
            let age = now - hour.end;
            let is_kept = age < KEPT_BY_THE_HOUR_MS;
            (!is_kept, if is_kept { -age } else { age })
        });
        due
    }

    /// The hour that began at `start` was read. `costs` is what OneUptime has of it now, if that
    /// was found out.
    fn was_read(&mut self, start: i64, costs: Option<String>, now: i64) {
        let Some(hour) = self.hours.get_mut(&start) else {
            return;
        };
        // This reading stands for every age that has passed.
        hour.next_age = ages_passed(now - hour.end).max(hour.next_age + 1);
        if costs.is_some() {
            hour.costs = costs;
        }
        if hour.next_age >= AGES_MS.len() {
            self.hours.remove(&start);
        }
    }

    /// Reads the hours that are due from `engine` and sends what has changed, with `engine_info`.
    /// When the engine or OneUptime does not answer, the rest waits for the next look as well.
    pub(super) async fn read_due(
        &mut self,
        engine: &mut Engine,
        engine_info: &KubernetesCostEngineInfo,
        shipper: &CostShipper,
        shutdown: &watch::Receiver<bool>,
        now: i64,
    ) {
        let url = &engine.client.base_url;
        let (here, elsewhere): (Vec<SentHour>, Vec<SentHour>) = self
            .due(now)
            .into_iter()
            .partition(|hour| hour.engine == *url && engine.reconciles());
        if !elsewhere.is_empty() {
            let why = "the engine that priced some of the hours is not the one that is read now, or does not reconcile its prices with a bill any more";
            self.last_error = Some(why.to_string());
        }
        for hour in here.into_iter().take(READINGS_PER_LOOK) {
            if *shutdown.borrow() {
                return;
            }
            let read = self.read(&hour, engine, engine_info, shipper, now).await;
            if let Err(error) = read {
                warn!(
                    error,
                    "could not correct an hour's costs; trying again at the next look"
                );
                self.last_error = Some(error);
                return;
            }
        }
    }

    async fn read(
        &mut self,
        hour: &SentHour,
        engine: &mut Engine,
        engine_info: &KubernetesCostEngineInfo,
        shipper: &CostShipper,
        now: i64,
    ) -> Result<(), String> {
        let start = DateTime::from_timestamp_millis(hour.start).unwrap_or_default();
        let end = DateTime::from_timestamp_millis(hour.end).unwrap_or_default();
        let answer = engine.client.fetch_allocations(start, end).await;
        let rows = answer.map_err(|error| format!("the cost engine did not answer: {error}"))?;
        if let Err(why) = check_hour(&rows, hour.start, hour.end, &engine.cluster) {
            debug!(hour = %start, why, "a later reading does not hold the hour, which stays as it is");
            self.was_read(hour.start, None, now);
            return Ok(());
        }
        let rows: Vec<KubernetesCostAllocationIngestRow> = rows
            .iter()
            .map(|row| map_allocation_to_row(row, start, end))
            .collect();
        // OneUptime corrects the costs of a container by one row.
        let rows = collapse_by_identity(&rows);
        let costs = Some(correction_fingerprint(&rows));
        if costs != hour.costs {
            let count = rows.len();
            let sent = shipper.ship(rows, Some(engine_info.clone()), true).await;
            sent.map_err(|error| error.to_string())?;
            self.corrected += 1;
            self.last_error = None;
            info!(hour = %start, rows = count, "corrected an hour's costs, as the cost engine reconciled them");
        }
        self.was_read(hour.start, costs, now);
        Ok(())
    }

    /// What the health answer says of them, once there are any.
    pub(super) fn health(&self) -> Option<CostCorrectionsHealth> {
        let are_any = !self.hours.is_empty() || self.corrected > 0;
        are_any.then(|| CostCorrectionsHealth {
            windows_to_read_again: self.hours.len(),
            windows_corrected: self.corrected,
            last_correction_error: self.last_error.clone(),
        })
    }
}

/// How many of the ages an hour that ended so long ago has passed.
fn ages_passed(age: i64) -> usize {
    AGES_MS.iter().filter(|at| **at <= age).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 500_000 * HOUR_MS;

    /// The hour that ended so many hours before `NOW`.
    fn hour_that_ended(ago: i64) -> SentHour {
        let end = NOW - ago * HOUR_MS;
        let engine = "http://kubecost.example.com:9090";
        SentHour::new(engine, end - HOUR_MS, end, "sent".to_string())
    }

    /// Those that know of no hours before the ones they are given.
    fn corrections() -> Corrections {
        Corrections {
            knows_earlier_hours: true,
            ..Corrections::default()
        }
    }

    /// How many hours before `NOW` the hours ended that are due at `now`.
    fn due(corrections: &mut Corrections, now: i64) -> Vec<i64> {
        let hours = corrections.due(now);
        hours
            .iter()
            .map(|hour| (NOW - hour.end) / HOUR_MS)
            .collect()
    }

    #[test]
    fn an_hour_is_read_at_each_age_and_then_forgotten() {
        let mut corrections = corrections();
        let hour = hour_that_ended(0);
        let start = hour.start;
        corrections.keep(hour, true, NOW);
        for (age, waits_until) in [(36, 47), (47, 96), (96, 200)] {
            let now = NOW + age * HOUR_MS;
            assert!(due(&mut corrections, now - 1).is_empty(), "{age}");
            // It is due until it was read.
            assert_eq!(due(&mut corrections, now), [0], "{age}");
            assert_eq!(due(&mut corrections, now + 1), [0], "{age}");
            corrections.was_read(start, None, now + 1);
            let before_next = NOW + waits_until * HOUR_MS - 1;
            assert!(due(&mut corrections, before_next).is_empty(), "{age}");
        }
        assert_eq!(corrections.health(), None);
    }

    #[test]
    fn a_reading_stands_for_every_age_that_has_passed() {
        let mut corrections = corrections();
        // One that was sent late has passed its first age, one its last.
        for ago in [0, 40, 97] {
            corrections.keep(hour_that_ended(ago), true, NOW);
        }
        assert!(due(&mut corrections, NOW + 6 * HOUR_MS).is_empty());
        assert_eq!(due(&mut corrections, NOW + 7 * HOUR_MS), [40]);

        let late = NOW + 50 * HOUR_MS;
        assert_eq!(due(&mut corrections, late), [0, 40]);
        corrections.was_read(hour_that_ended(0).start, Some("new".to_string()), late);
        assert_eq!(due(&mut corrections, late), [40]);
        // What cannot be read is given up some hours after its last age.
        assert_eq!(due(&mut corrections, NOW + 62 * HOUR_MS), [40]);
        assert!(due(&mut corrections, NOW + 63 * HOUR_MS).is_empty());
        assert_eq!(due(&mut corrections, NOW + 102 * HOUR_MS), [0]);
        assert!(due(&mut corrections, NOW + 103 * HOUR_MS).is_empty());
        assert_eq!(corrections.health(), None);
    }

    #[test]
    fn the_first_hour_brings_the_ones_of_the_last_four_days() {
        let mut corrections = Corrections::default();
        corrections.keep(hour_that_ended(1), true, NOW);
        assert_eq!(corrections.hours.len(), 96);
        // First what Kubecost may soon drop, then what it may still have.
        let expected: Vec<i64> = (36..49).rev().chain(49..=96).collect();
        assert_eq!(due(&mut corrections, NOW), expected);
        for ago in 36..49 {
            corrections.was_read(hour_that_ended(ago).start, None, NOW);
        }
        assert_eq!(due(&mut corrections, NOW), expected[13..]);

        // Each has the age it last passed behind it, and is read at the next one.
        let hour = |ago: i64| corrections.hours.get(&hour_that_ended(ago).start);
        assert_eq!(hour(40).map(|hour| hour.next_age), Some(1));
        assert_eq!(hour(47).map(|hour| hour.next_age), Some(2));
        assert_eq!(hour(20).map(|hour| hour.next_age), Some(0));
        // The one that this agent sent is known, the ones before are not.
        let costs = |ago: i64| hour(ago).map(|hour| hour.costs.is_some());
        assert_eq!((costs(1), costs(2)), (Some(true), Some(false)));
    }

    #[test]
    fn only_the_hours_of_an_engine_that_reconciles_are_kept() {
        let mut corrections = Corrections::default();
        corrections.keep(hour_that_ended(3), false, NOW);
        assert_eq!(corrections.health(), None);
        // It says so later, and once it did, a time without its word changes nothing.
        corrections.keep(hour_that_ended(2), true, NOW);
        let kept = corrections.hours.len();
        corrections.keep(hour_that_ended(1), false, NOW);
        assert_eq!(corrections.hours.len(), kept + 1);
    }
}
