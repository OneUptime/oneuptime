//! The lists people choose from: a signal's attributes and their values in the explorers and in a
//! dashboard's variables, and the metrics and labels Grafana offers (Node's
//! `TelemetryAttributeService.ts`).
//!
//! The time they are read from may hold billions of rows. So each read has a budget of rows,
//! which it spends on the newest first, and what it found is kept for a while.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_db_ch::{BudgetedRows, QueryGuardrailTier, QuerySettings, Statement};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::scope::{SnappedWindowBucket, SnappedWindowCache};
use crate::shared_reads::SharedReads;
use crate::AnalyticsApiError;

/// How long a lookup that ran out of time is not tried again.
const STOPPED_KEPT_FOR: Duration = Duration::from_secs(60);

/// The longest list that is kept, in bytes of its text.
const MAX_KEPT_BYTES: usize = 1 << 20;

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// A budget of one lookup, which its caller waits for with each attribute they type.
pub(crate) const LOOKUP: u64 = 1;

/// A budget of ten lookups: for a list of all of a project's metric points or logs.
pub(crate) const PROJECT_LIST: u64 = 10;

/// What a read of a list may cost, in lookups of so many rows each
/// (`CLICKHOUSE_SUGGESTION_MAX_ROWS_TO_READ`). ClickHouse stops there and answers what it found.
pub(crate) fn list_budget(lookups: u64) -> QuerySettings {
    let rows = QueryGuardrailTier::Suggestion.limits().max_rows_to_read;
    QuerySettings {
        max_rows_to_read: Some(rows.saturating_mul(lookups)),
        ..QuerySettings::suggestion()
    }
}

/// The settings to read the measurements of incidents, alerts and scheduled maintenance with. Each
/// is written again while it changes: of a part of its writings, the last may not be the last.
pub(crate) fn whole_list() -> QuerySettings {
    QuerySettings {
        max_rows_to_read: Some(0),
        max_bytes_to_read: Some(0),
        read_overflow_mode: None,
        ..QuerySettings::suggestion()
    }
}

/// How the rows of a table are sorted within a day, which tells what a read of only its newest
/// rows costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SortedBy {
    /// Logs, spans, exceptions and security events.
    Time,
    /// Metric points.
    MetricName,
}

/// The time rows are read from, in milliseconds since 1970, both ends included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReadWindow {
    pub(crate) start_ms: i64,
    pub(crate) end_ms: i64,
}

impl ReadWindow {
    /// The window widened to whole steps of the time `keep` keeps a list: those who look at the
    /// same range within a step ask the same question, and share its answer.
    pub(crate) fn widened(self, keep: Keep) -> Self {
        let step = keep.step_ms();
        let start_ms = self.start_ms.div_euclid(step) * step;
        let end_ms = self.end_ms.saturating_add(step - 1).div_euclid(step) * step;
        Self {
            start_ms,
            // A moment: the step after it.
            end_ms: end_ms.max(start_ms + step),
        }
    }

    /// Its newest part, then the rest: the last hour, or the last day where rows are sorted by
    /// metric. A range such as "today" ends later than the telemetry there is at `now_ms`.
    fn newest_first(self, sorted: SortedBy, now_ms: i64) -> Vec<Self> {
        let newest = self.end_ms.min(now_ms);
        let newest_from = match sorted {
            SortedBy::Time => newest.saturating_sub(HOUR_MS),
            SortedBy::MetricName => newest.saturating_sub(1).div_euclid(DAY_MS) * DAY_MS,
        };
        self.newest_from(newest_from)
    }

    /// Its newest quarter of an hour at least, then the rest, for two reads of metric points side
    /// by side. Points are sorted by metric, so a budget reaches those of the first metrics alone,
    /// but a quarter of an hour of all of them: whoever reports all the time is in the first part.
    pub(crate) fn newest_minutes_first(self, now_ms: i64) -> Vec<Self> {
        let quarter_ago = self.end_ms.min(now_ms).saturating_sub(HOUR_MS / 4);
        let step = Keep::Values.step_ms();
        self.newest_from(quarter_ago.div_euclid(step) * step)
    }

    /// The part from `at_ms` on, then the one before it.
    fn newest_from(self, at_ms: i64) -> Vec<Self> {
        if at_ms <= self.start_ms {
            return vec![self];
        }
        vec![
            Self {
                start_ms: at_ms,
                ..self
            },
            Self {
                end_ms: at_ms,
                ..self
            },
        ]
    }

    /// Adds the rows a list is made from as a table: `rows_of` adds the `SELECT` of those in one
    /// part of the window, told how many parts there are. Left to itself ClickHouse reads the
    /// oldest rows first, and in a busy project its budget is spent before it reaches a pod that
    /// started today.
    pub(crate) fn append_newest_first(
        self,
        stmt: &mut Statement,
        sorted: SortedBy,
        rows_of: impl Fn(&mut Statement, Self, usize),
    ) {
        let parts = self.newest_first(sorted, Utc::now().timestamp_millis());
        stmt.push_sql("(");
        for (place, part) in parts.iter().enumerate() {
            if place > 0 {
                stmt.push_sql(" UNION ALL ");
            }
            rows_of(stmt, *part, parts.len());
        }
        stmt.push_sql(")");
    }
}

/// How long a list is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Keep {
    /// An hour: which attributes telemetry has seldom changes. An empty list is not kept: the
    /// first telemetry may come any moment.
    Names,
    /// Five minutes: pods and versions come and go.
    Values,
    /// An hour: how often metrics are sent seldom changes. Where their points do not tell yet, they
    /// are asked again after a minute.
    Pace,
}

impl Keep {
    const fn step_ms(self) -> i64 {
        match self {
            Self::Names | Self::Pace => HOUR_MS,
            Self::Values => HOUR_MS / 12,
        }
    }

    /// How long a list is kept, or one that `is_empty`: `None` where it is not.
    const fn time(self, is_empty: bool) -> Option<Duration> {
        match self {
            Self::Names if is_empty => None,
            Self::Pace if is_empty => Some(Duration::from_secs(60)),
            _ => Some(Duration::from_millis(self.step_ms().unsigned_abs())),
        }
    }
}

/// A list, as far as its budget reached.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FoundList<T> {
    pub(crate) entries: Vec<T>,
    /// Whether it is known to lack nothing.
    pub(crate) is_complete: bool,
}

/// One that nothing was read for.
impl<T> Default for FoundList<T> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            is_complete: false,
        }
    }
}

impl<T> FoundList<T> {
    /// What `entry_of` makes of each row of a read that answers `limit` at most.
    pub(crate) fn of(
        found: &BudgetedRows,
        limit: usize,
        entry_of: impl Fn(&Value) -> Option<T>,
    ) -> Self {
        Self {
            entries: found.rows.iter().filter_map(entry_of).collect(),
            is_complete: found.is_complete && found.rows.len() < limit,
        }
    }

    /// The list with the entries of another one.
    pub(crate) fn and(mut self, more: Self) -> Self {
        self.entries.extend(more.entries);
        self.is_complete &= more.is_complete;
        self
    }
}

impl FoundList<String> {
    /// The first of `texts` by name: `limit` at most, and no more than are kept, as everybody who
    /// asks would read a list again that is not. It is complete where that leaves none out.
    pub(crate) fn first_of(mut texts: Vec<String>, limit: usize) -> Self {
        texts.sort_unstable();
        texts.dedup();
        // Around its entries a list has a few words of JSON.
        let mut left = MAX_KEPT_BYTES - 100;
        let fitting = texts.iter().take(limit).take_while(|text| {
            let bytes = serde_json::to_string(text).map_or(usize::MAX, |json| json.len() + 1);
            let is_fitting = bytes <= left;
            left = left.saturating_sub(bytes);
            is_fitting
        });
        let fitting = fitting.count();
        let is_complete = fitting == texts.len();
        texts.truncate(fitting);
        Self {
            entries: texts,
            is_complete,
        }
    }
}

/// What the cache holds of a question.
#[derive(Debug, Serialize, Deserialize)]
enum Kept<T> {
    Found(FoundList<T>),
    /// The lookup ran out of time, with what whoever asked was told.
    Stopped(String),
}

/// The lists kept for whoever asks next, and those being read.
#[derive(Debug, Clone, Default)]
pub(crate) struct KeptLists {
    cache: SnappedWindowCache,
    /// Each as the text it is kept as.
    reads: SharedReads<Result<Arc<str>, AnalyticsApiError>>,
}

impl KeptLists {
    pub(crate) fn new(cache: SnappedWindowCache) -> Self {
        Self {
            cache,
            reads: SharedReads::default(),
        }
    }

    /// The list that answers `question` in a project: the one kept of it, else what `read` finds,
    /// which is then kept. Everything the answer depends on is part of the question, and above all
    /// whose telemetry the caller may read.
    pub(crate) async fn list<T, F>(
        &self,
        keep: Keep,
        project_id: &str,
        question: &Value,
        read: impl FnOnce() -> F,
    ) -> Result<FoundList<T>, AnalyticsApiError>
    where
        T: Serialize + DeserializeOwned,
        F: Future<Output = Result<FoundList<T>, AnalyticsApiError>>,
    {
        let bucket = SnappedWindowBucket::for_window(None, None);
        let key = SnappedWindowCache::build_key("telemetry-list", project_id, question, bucket);
        let cache = self.cache.backend();
        // Without its cache a list is read each time.
        let kept = cache.get(&key).await.unwrap_or_default();
        let kept: Kept<T> = match kept.and_then(|text| serde_json::from_str(&text).ok()) {
            Some(kept) => kept,
            None => {
                let text = self
                    .reads
                    .read(&key, || async {
                        let (kept, time) = match read().await {
                            Ok(list) => {
                                let time = keep.time(list.entries.is_empty());
                                (Kept::Found(list), time)
                            }
                            Err(AnalyticsApiError::Timeout(message)) => {
                                (Kept::Stopped(message), Some(STOPPED_KEPT_FOR))
                            }
                            Err(error) => return Err(error),
                        };
                        let text = serde_json::to_string(&kept).map_err(not_json)?;
                        if let Some(time) = time.filter(|_| text.len() <= MAX_KEPT_BYTES) {
                            let _ = cache.set(&key, text.clone(), time).await;
                        }
                        Ok(Arc::from(text))
                    })
                    .await?;
                serde_json::from_str(&text).map_err(not_json)?
            }
        };
        match kept {
            Kept::Found(list) => Ok(list),
            Kept::Stopped(message) => Err(AnalyticsApiError::Timeout(message)),
        }
    }
}

fn not_json(error: serde_json::Error) -> AnalyticsApiError {
    AnalyticsApiError::Internal(format!("a list could not be kept as JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_is_read_from_its_newest_rows_first() {
        const NOW: i64 = 20_000 * DAY_MS + 7 * HOUR_MS + 1;
        let window = |start_ms: i64, end_ms: i64| ReadWindow { start_ms, end_ms };
        let (hour_ago, today) = (NOW - HOUR_MS, 20_000 * DAY_MS);
        let (yesterday, tonight) = (NOW - DAY_MS, 20_001 * DAY_MS);
        for (asked, sorted, parts) in [
            (
                window(yesterday, NOW),
                SortedBy::Time,
                vec![window(hour_ago, NOW), window(yesterday, hour_ago)],
            ),
            (
                window(yesterday, NOW),
                SortedBy::MetricName,
                vec![window(today, NOW), window(yesterday, today)],
            ),
            // "Today", asked in the morning: its newest hour is the last one.
            (
                window(today, tonight),
                SortedBy::Time,
                vec![window(hour_ago, tonight), window(today, hour_ago)],
            ),
            (
                window(today, tonight),
                SortedBy::MetricName,
                vec![window(today, tonight)],
            ),
            // An hour, and a range that is all to come.
            (
                window(hour_ago, NOW),
                SortedBy::Time,
                vec![window(hour_ago, NOW)],
            ),
            (
                window(tonight, tonight + DAY_MS),
                SortedBy::Time,
                vec![window(tonight, tonight + DAY_MS)],
            ),
        ] {
            assert_eq!(asked.newest_first(sorted, NOW), parts, "{asked:?}");
        }
    }

    #[test]
    fn metric_points_are_read_from_the_newest_minutes_and_from_the_rest() {
        const MINUTE: i64 = 60_000;
        // Two minutes after a step of five.
        const NOW: i64 = 20_000 * DAY_MS + 62 * MINUTE;
        let window = |start_ms: i64, end_ms: i64| ReadWindow { start_ms, end_ms };
        let newest = 20_000 * DAY_MS + 45 * MINUTE;
        for (asked, parts) in [
            (
                window(NOW - DAY_MS, NOW + 3 * MINUTE),
                vec![
                    window(newest, NOW + 3 * MINUTE),
                    window(NOW - DAY_MS, newest),
                ],
            ),
            // A range that ended before: its own last minutes.
            (
                window(0, 60 * MINUTE),
                vec![window(45 * MINUTE, 60 * MINUTE), window(0, 45 * MINUTE)],
            ),
            (window(newest, NOW), vec![window(newest, NOW)]),
            (window(NOW, NOW + DAY_MS), vec![window(NOW, NOW + DAY_MS)]),
        ] {
            assert_eq!(asked.newest_minutes_first(NOW), parts, "{asked:?}");
        }
    }

    #[test]
    fn a_list_is_cut_to_what_is_kept_of_it() {
        let first = |texts: &[&str], limit: usize| {
            let texts = texts.iter().map(ToString::to_string).collect();
            let list = FoundList::first_of(texts, limit);
            (list.entries, list.is_complete)
        };
        let all = vec!["a".to_string(), "b".to_string()];
        assert_eq!(first(&["b", "a", "b"], 2), (all, true));
        assert_eq!(first(&["b", "a"], 1), (vec!["a".to_string()], false));

        // Quotes take two bytes each as JSON.
        let long = (0..1_000).map(|n| format!("{n:04}{}", "\"".repeat(600)));
        let list = FoundList::first_of(long.collect(), 1_000);
        assert!(!list.is_complete);
        assert_eq!(
            list.entries.first().and_then(|text| text.get(..4)),
            Some("0000")
        );
        let kept = serde_json::to_string(&Kept::Found(list)).map(|text| text.len());
        let bytes = MAX_KEPT_BYTES - 2_000..=MAX_KEPT_BYTES;
        assert!(
            kept.as_ref().is_ok_and(|kept| bytes.contains(kept)),
            "{kept:?}"
        );
    }

    #[test]
    fn those_who_ask_within_a_step_ask_the_same() {
        let minute = 60_000;
        let asked = |start_ms, end_ms| ReadWindow { start_ms, end_ms };
        assert_eq!(
            asked(61 * minute, 122 * minute).widened(Keep::Values),
            asked(60 * minute, 125 * minute)
        );
        assert_eq!(
            asked(61 * minute, 122 * minute).widened(Keep::Names),
            asked(60 * minute, 180 * minute)
        );
        // What is on a step already stays; a moment is the step after it.
        assert_eq!(
            asked(60 * minute, 120 * minute).widened(Keep::Values),
            asked(60 * minute, 120 * minute)
        );
        assert_eq!(
            asked(60 * minute, 60 * minute).widened(Keep::Values),
            asked(60 * minute, 65 * minute)
        );
    }

    #[test]
    fn what_was_not_found_is_looked_for_again_sooner() {
        let minutes = |minutes: u64| Some(Duration::from_secs(60 * minutes));
        for (keep, found, nothing) in [
            (Keep::Names, minutes(60), None),
            (Keep::Values, minutes(5), minutes(5)),
            (Keep::Pace, minutes(60), minutes(1)),
        ] {
            assert_eq!((keep.time(false), keep.time(true)), (found, nothing));
        }
    }

    #[tokio::test]
    async fn unserializable_list_returns_internal_error() {
        struct Unserializable;
        impl Serialize for Unserializable {
            fn serialize<S: serde::Serializer>(&self, _s: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("cannot serialize"))
            }
        }
        impl<'de> Deserialize<'de> for Unserializable {
            fn deserialize<D: serde::Deserializer<'de>>(_d: D) -> Result<Self, D::Error> {
                Ok(Self)
            }
        }

        let lists = KeptLists::new(SnappedWindowCache::new(Arc::new(
            ou_cache::LocalCacheBackend::new(16),
        )));
        let err = lists
            .list(
                Keep::Names,
                "proj-1",
                &serde_json::json!({"q": 1}),
                || async {
                    Ok(FoundList {
                        entries: vec![Unserializable],
                        is_complete: true,
                    })
                },
            )
            .await
            .err();
        assert!(
            matches!(err, Some(AnalyticsApiError::Internal(ref msg)) if msg.contains("a list could not be kept as JSON")),
            "{err:?}"
        );
    }
}
