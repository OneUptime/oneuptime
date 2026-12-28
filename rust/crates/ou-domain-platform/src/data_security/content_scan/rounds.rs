//! How the scans of a store get around it. One that reaches a limit leaves the rest to the next, and
//! the search for names and addresses has turns of its own, so a big store is read whole in a round
//! of several scans. What a scan saw counts until two rounds went by without it.

use crate::data_security::checks::FINDING_FRESHNESS_IN_DAYS;
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_data_classifier::ner_model::ScanPart;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Where a store's `contentScanState` keeps the rounds of its scans.
pub(in crate::data_security) const ROUNDS_KEY: &str = "rounds";

/// The rounds of a store's scans.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(in crate::data_security) struct ScanRounds {
    /// When the last two whole ones began, the older one first.
    whole: Vec<DateTime<Utc>>,
    /// How many scans the last whole one took.
    took: i32,
    /// When the one under way began.
    began: Option<DateTime<Utc>>,
    /// How many scans it has had.
    scans: i32,
    /// How many tables, indices, containers or path patterns they got around.
    passed: usize,
}

impl ScanRounds {
    /// Those that a store's state keeps. Where it keeps none, its last scan, at `scanned_at`, read
    /// all of it.
    pub(in crate::data_security) fn read(
        kept: Option<&Value>,
        scanned_at: Option<DateTime<Utc>>,
    ) -> Self {
        kept.and_then(|kept| Self::deserialize(kept).ok())
            .unwrap_or_else(|| Self {
                whole: scanned_at.into_iter().collect(),
                ..Self::default()
            })
    }

    /// Counts in a scan at `now` that got around `part` of the store, or all of it. One that could
    /// read nothing says that there is nothing to get around, and one that got around none, or does
    /// not know how much there is, ends no round.
    pub(super) fn add(&mut self, part: Option<ScanPart>, now: DateTime<Utc>) {
        if part.is_some_and(|part| part.all == 0) {
            return;
        }
        // As exact as what the scan found is dated.
        let began = *self.began.get_or_insert(now.trunc_subsecs(3));
        self.scans += 1;
        let ends = part.is_none_or(|part| {
            self.passed = self.passed.saturating_add(part.passed);
            part.passed > 0 && self.passed >= part.all
        });
        if ends {
            *self = Self {
                whole: self
                    .whole
                    .last()
                    .copied()
                    .into_iter()
                    .chain([began])
                    .collect(),
                took: self.scans,
                ..Self::default()
            };
        }
    }

    /// Since when a scan must have seen what counts toward its store at `now`: in the last thirty
    /// days. What was seen since the last but one whole round began counts too, for as long as two
    /// rounds take with a scan every `scan_interval`, so that nothing lapses before its turn.
    pub(in crate::data_security) fn counted_since(
        &self,
        now: DateTime<Utc>,
        scan_interval: Duration,
    ) -> DateTime<Utc> {
        let since = now - Duration::days(FINDING_FRESHNESS_IN_DAYS);
        let round = scan_interval * self.took.max(self.scans).max(1);
        let before = self.whole.first().copied().or(self.began);
        before.map_or(since, |before| since.min(before.max(now - round * 2)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn day(number: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default() + Duration::days(number)
    }

    /// The rounds after scans that each got around `part` of a store, on the days `on`.
    fn after(on: &[i64], part: Option<ScanPart>) -> ScanRounds {
        let mut rounds = ScanRounds::default();
        for number in on {
            rounds.add(part, day(*number));
        }
        rounds
    }

    #[test]
    fn what_the_last_two_rounds_saw_counts() {
        let half = Some(ScanPart { passed: 5, all: 10 });
        let third = Some(ScanPart { passed: 4, all: 10 });
        let nothing = Some(ScanPart::default());
        let no_table = Some(ScanPart { passed: 0, all: 10 });
        for (interval, on, part, now, since) in [
            // Stores that each scan reads whole. The first scan, and the second one is late.
            (1, &[0, 1][..], None, 2, -28),
            (30, &[], None, 31, 1),
            (30, &[0], None, 31, 0),
            (30, &[0, 30], None, 35, 0),
            // The third one is late: what the first one saw has had its time.
            (30, &[0, 30], None, 61, 1),
            // They were a day apart until now: what they did not see for a month stays away.
            (30, &[29, 30], None, 30, 0),
            // Two scans get around the store, and then three.
            (30, &[0], half, 45, 0),
            (30, &[0, 30, 60], half, 89, 0),
            (30, &[0, 30, 60, 90], half, 119, 0),
            (30, &[0, 30, 60, 90], half, 121, 1),
            (30, &[0, 30, 60, 90, 120, 150], half, 150, 60),
            (30, &[0, 30, 60, 90, 120], third, 149, 0),
            (30, &[0, 30, 60, 90, 120, 150], third, 179, 0),
            (
                30,
                &[0, 30, 60, 90, 120, 150, 180, 210, 240],
                third,
                240,
                90,
            ),
            // One a day.
            (1, &[0, 1, 2, 3], half, 40, 10),
            // One that reads nothing leaves them as they are.
            (30, &[0, 30, 60], nothing, 60, 30),
            // Those that end before they get by the first table are scans of a round all the same.
            (30, &[0, 30, 60], no_table, 90, 0),
        ] {
            let rounds = after(on, part);
            assert_eq!(
                rounds.counted_since(day(now), Duration::days(interval)),
                day(since),
                "{interval} {on:?} {part:?} {now}: {rounds:?}"
            );
        }
    }

    #[test]
    fn a_scan_that_does_not_know_how_much_is_left_ends_no_round() {
        let mut rounds = after(&[0], Some(ScanPart { passed: 5, all: 10 }));
        // The store has more files than one scan lists now.
        for number in 1..=20 {
            rounds.add(Some(ScanPart { passed: 0, all: 3 }), day(number));
        }
        assert_eq!((rounds.whole.len(), rounds.scans), (0, 21));
        rounds.add(None, day(21));
        assert_eq!((rounds.whole, rounds.took), (vec![day(0)], 22));
    }

    #[test]
    fn the_rounds_of_a_store_are_kept_as_exact_as_its_findings() {
        let scanned_at = day(0) + Duration::microseconds(1_500);
        // The last scan of a store without them read all of it.
        let mut rounds = ScanRounds::read(None, Some(day(-1)));
        rounds.add(Some(ScanPart { passed: 3, all: 7 }), scanned_at);
        let kept = json!(rounds);
        assert_eq!(
            kept,
            json!({
                "whole": [day(-1)],
                "took": 0,
                "began": day(0) + Duration::milliseconds(1),
                "scans": 1,
                "passed": 3,
            })
        );
        assert_eq!(ScanRounds::read(Some(&kept), None), rounds);
    }
}
