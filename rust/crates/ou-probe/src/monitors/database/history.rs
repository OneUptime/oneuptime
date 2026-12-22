//! The previous check's counters, per Database monitor (`DatabaseCounterHistory.ts`).
//!
//! Cache Hit Ratio and Rollback Ratio are divided from counters the engine keeps from the
//! moment its statistics start. Divided as read they are ratios over the server's whole
//! life, which barely move, so each check divides what the counters moved since the
//! previous check of the same monitor on this probe. This keeps that previous reading,
//! only the counters the ratios need, in the probe's memory: per monitor and database, per
//! probe process (one that restarts has none, and its first check carries neither ratio),
//! and bounded, the monitors checked longest ago forgotten first.

use crate::monitors::sql::{is_js_space, SqlConnectionConfig};
use parking_lot::Mutex;
use serde_json::json;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// The raw columns the ratios are divided from (`DATABASE_RATIO_COUNTER_COLUMNS`).
pub(crate) const RATIO_COUNTER_COLUMNS: [&str; 6] = [
    // PostgreSQL: Cache Hit Ratio.
    "blks_hit",
    "blks_read",
    // PostgreSQL: Rollback Ratio.
    "xact_commit",
    "xact_rollback",
    // MySQL: Cache Hit Ratio (the InnoDB buffer pool).
    "bp_read_requests",
    "bp_disk_reads",
];

/// How many monitors' readings are kept (`DATABASE_COUNTER_HISTORY_MAX_ENTRIES`).
const MAX_ENTRIES: usize = 20_000;

/// A check's ratio counters, by column.
pub(crate) type Counters = BTreeMap<&'static str, f64>;

/// The readings of every monitor this probe checked, shared by every clone.
#[derive(Debug, Clone)]
pub(crate) struct CounterHistory {
    readings: Arc<Mutex<Readings>>,
    max_entries: usize,
}

/// The readings by key, and the keys from the one checked longest ago.
#[derive(Debug, Default)]
struct Readings {
    by_key: HashMap<String, (u64, Counters)>,
    by_age: BTreeMap<u64, String>,
    next: u64,
}

impl Default for CounterHistory {
    fn default() -> Self {
        Self::with_max_entries(MAX_ENTRIES)
    }
}

impl CounterHistory {
    /// A history keeping at most `max_entries` readings (at least one).
    pub(crate) fn with_max_entries(max_entries: usize) -> Self {
        Self {
            readings: Arc::default(),
            max_entries: max_entries.max(1),
        }
    }

    /// Keeps this check's reading under `key` and hands back the previous one, if this probe
    /// read the database for the monitor before. A full history forgets the monitor checked
    /// longest ago.
    pub(crate) fn swap(&self, key: String, counters: Counters) -> Option<Counters> {
        let mut readings = self.readings.lock();
        let previous = readings.by_key.remove(&key).map(|(age, counters)| {
            readings.by_age.remove(&age);
            counters
        });
        let age = readings.next;
        readings.next += 1;
        readings.by_age.insert(age, key.clone());
        readings.by_key.insert(key, (age, counters));
        // One reading was added, so at most one is too many.
        if readings.by_key.len() > self.max_entries {
            let oldest = readings
                .by_age
                .pop_first()
                .map(|(_, key)| key)
                .unwrap_or_default();
            readings.by_key.remove(&oldest);
        }
        previous
    }

    /// How many readings are kept.
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.readings.lock().by_key.len()
    }
}

/// Which monitor and which database a reading belongs to
/// (`getDatabaseCounterHistoryKey`). The password is never part of it.
pub(crate) fn counter_key(monitor_id: &str, connection: &SqlConnectionConfig) -> String {
    json!([
        monitor_id,
        connection.database_type,
        connection.host.trim_matches(is_js_space).to_lowercase(),
        connection.port_text(),
        connection.database_name,
        connection.username,
    ])
    .to_string()
}

/// The ratio counters among a check's raw columns, the finite ones
/// (`pickDatabaseRatioCounters`).
pub(crate) fn ratio_counters(raw_columns: &HashMap<String, f64>) -> Counters {
    RATIO_COUNTER_COLUMNS
        .into_iter()
        .filter_map(|column| {
            let value = *raw_columns.get(column)?;
            value.is_finite().then_some((column, value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn counters(blks_hit: f64) -> Counters {
        Counters::from([("blks_hit", blks_hit)])
    }

    #[test]
    fn a_reading_is_swapped_for_the_previous_one() {
        let history = CounterHistory::default();
        assert_eq!(history.swap("a".to_string(), counters(1.0)), None);
        assert_eq!(history.swap("b".to_string(), counters(5.0)), None);
        assert_eq!(
            history.swap("a".to_string(), counters(2.0)),
            Some(counters(1.0))
        );
        assert_eq!(
            history.swap("a".to_string(), counters(3.0)),
            Some(counters(2.0))
        );
        assert_eq!(history.len(), 2);
        // Clones share the readings.
        assert_eq!(
            history.clone().swap("b".to_string(), counters(6.0)),
            Some(counters(5.0))
        );
    }

    #[test]
    fn a_full_history_forgets_the_monitor_checked_longest_ago() {
        let history = CounterHistory::with_max_entries(2);
        history.swap("a".to_string(), counters(1.0));
        history.swap("b".to_string(), counters(1.0));
        // Checking "a" again makes "b" the one checked longest ago.
        history.swap("a".to_string(), counters(2.0));
        history.swap("c".to_string(), counters(1.0));
        assert_eq!(history.len(), 2);
        assert_eq!(history.swap("b".to_string(), counters(9.0)), None);
        assert_eq!(
            history.swap("c".to_string(), counters(2.0)),
            Some(counters(1.0))
        );
        // A history keeps one reading at least.
        let tiny = CounterHistory::with_max_entries(0);
        tiny.swap("a".to_string(), counters(1.0));
        assert_eq!(
            tiny.swap("a".to_string(), counters(2.0)),
            Some(counters(1.0))
        );
    }

    #[test]
    fn a_key_names_the_monitor_and_the_database_without_the_password() {
        let connection = SqlConnectionConfig::from_json(
            &json!({
                "databaseType": "MySQL",
                "host": " DB.Internal ",
                "databaseName": "app",
                "username": "monitor",
                "password": concat!("hun", "ter2"),
            }),
            10_000.0,
        );
        let key = counter_key("mon-1", &connection);
        assert_eq!(
            key,
            r#"["mon-1","MySQL","db.internal","5432","app","monitor"]"#
        );
        assert_eq!(
            counter_key("mon-2", &connection),
            key.replace("mon-1", "mon-2")
        );
    }

    #[test]
    fn only_the_finite_ratio_counters_are_kept() {
        let raw = HashMap::from([
            ("blks_hit".to_string(), 10.0),
            ("blks_read".to_string(), f64::INFINITY),
            ("bp_disk_reads".to_string(), 3.0),
            ("connections_total".to_string(), 4.0),
        ]);
        assert_eq!(
            ratio_counters(&raw),
            Counters::from([("blks_hit", 10.0), ("bp_disk_reads", 3.0)])
        );
    }
}
