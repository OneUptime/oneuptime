//! How many records with sensitive data a store holds. A scan estimates it for each table, index and
//! path pattern that it reads, and one that reaches a limit leaves the rest to the next. Of those,
//! what the last scan that read them estimated counts for as long as what it found there.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// Where a store's `contentScanState` keeps them.
pub(super) const RECORDS_KEY: &str = "sensitiveRecords";

/// The most places it keeps them of: those with the most.
const MAX_PLACES: usize = 1_000;

/// How many records with sensitive data a scan estimated in one place, and when.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Estimate {
    records: i64,
    at: DateTime<Utc>,
}

/// The records with sensitive data of a store, by the table, index or path pattern they are in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SensitiveRecords(BTreeMap<String, Estimate>);

impl SensitiveRecords {
    /// Those that a store's state keeps.
    pub(super) fn read(kept: Option<&Value>) -> Self {
        kept.and_then(|kept| Self::deserialize(kept).ok())
            .unwrap_or_default()
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many are in one place.
    pub(super) fn of(&self, place: &str) -> i64 {
        self.0.get(place).map_or(0, |estimate| estimate.records)
    }

    /// Takes in what a scan at `now` estimated of each place it knows. Of the others, those count
    /// that a scan knew at `since` or later.
    pub(super) fn add(
        &mut self,
        known: &BTreeMap<String, i64>,
        now: DateTime<Utc>,
        since: DateTime<Utc>,
    ) {
        self.0.retain(|_, estimate| estimate.at >= since);
        for (place, records) in known {
            let estimate = Estimate {
                records: *records,
                at: now,
            };
            self.0.insert(place.clone(), estimate);
        }
        self.0.retain(|_, estimate| estimate.records > 0);
        if self.0.len() > MAX_PLACES {
            let mut largest: Vec<_> = std::mem::take(&mut self.0).into_iter().collect();
            largest.sort_by_key(|(_, estimate)| Reverse(estimate.records));
            largest.truncate(MAX_PLACES);
            self.0 = largest.into_iter().collect();
        }
    }

    /// How many the store holds.
    pub(super) fn total(&self) -> i64 {
        self.0.values().fold(0, |total: i64, estimate| {
            total.saturating_add(estimate.records)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;
    use serde_json::json;

    fn day(number: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(1_800_000_000, 0).unwrap_or_default() + Duration::days(number)
    }

    fn read(places: &[(&str, i64)]) -> BTreeMap<String, i64> {
        let places = places.iter().copied();
        places.map(|(name, it)| (name.to_string(), it)).collect()
    }

    #[test]
    fn what_a_scan_did_not_read_counts_as_the_last_one_that_did_estimated_it() {
        let mut records = SensitiveRecords::default();
        assert!(records.is_empty());
        records.add(
            &read(&[("orders", 40), ("users", 900), ("logs", 0)]),
            day(0),
            day(-30),
        );
        assert_eq!(records.total(), 940);
        assert_eq!(
            json!(records),
            json!({
                "orders": { "records": 40, "at": day(0) },
                "users": { "records": 900, "at": day(0) },
            })
        );
        assert_eq!(SensitiveRecords::read(Some(&json!(records))), records);

        // One that is read again says how many it holds now, and one that holds none is let go.
        records.add(&read(&[("orders", 55), ("carts", 5)]), day(10), day(-20));
        assert_eq!(records.total(), 960);
        records.add(&read(&[("carts", 0)]), day(20), day(-10));
        assert_eq!(records.total(), 955);

        // What a scan saw too long ago does not count, and after one that read all only its own.
        records.add(&read(&[]), day(31), day(1));
        assert_eq!(records.total(), 55);
        records.add(&read(&[("users", 7)]), day(32), day(32));
        assert_eq!(records.total(), 7);
    }

    #[test]
    fn a_store_with_more_places_than_are_kept_keeps_the_largest() {
        let places: BTreeMap<String, i64> = (1..=1_002)
            .map(|number| (format!("t{number:04}"), number))
            .collect();
        let mut records = SensitiveRecords::default();
        records.add(&places, day(0), day(-30));
        assert_eq!(records.0.len(), MAX_PLACES);
        assert_eq!(records.total(), places.values().sum::<i64>() - 1 - 2);
        assert_eq!(SensitiveRecords::read(Some(&json!([1]))).total(), 0);
    }
}
