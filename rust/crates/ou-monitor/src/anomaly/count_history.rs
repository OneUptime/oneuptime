//! Reads the earlier weeks of a Logs or Traces monitor out of the per-minute rollups of logs and
//! spans (`CountWindowBaseline.read`).
//!
//! The rollups know the service and the severity or status of what they count, and nothing else.
//! A monitor that filters by more is counted in the rows themselves, or it would be compared
//! with everything its services sent.

use super::count_window::{kept_since, CountBaseline, WindowPlan};
use super::kept_reads::KeptReads;
use super::payload::Normal;
use super::settings::AnomalySettings;
use crate::infra_scoping::ch_ts;
use crate::telemetry_monitor::json_f64;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// A read has its whole answer within this time or none.
const READ_LIMITS: &str = "SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw'";

const KEPT_FOR: Duration = Duration::from_secs(3_600);

/// The count of each window something was sent in, by its number.
pub(crate) type WindowCounts = BTreeMap<i64, f64>;

/// What was read of earlier weeks.
#[derive(Debug, Default)]
pub(crate) struct KeptCounts {
    windows: KeptReads<WindowCounts>,
    first_heard: KeptReads<Option<NaiveDate>>,
}

/// What a Logs or Traces monitor counts, as its earlier weeks are read.
#[derive(Debug, Clone)]
pub(crate) struct CountedTelemetry {
    /// Its rollup, by the minute, and how that adds up what the monitor counts.
    pub(crate) rollup: &'static str,
    pub(crate) sum: String,
    /// The project and the services.
    pub(crate) scope: String,
    /// The table the rollup is made from and its time, for a monitor that filters by more.
    pub(crate) rows: &'static str,
    pub(crate) time: &'static str,
    pub(crate) narrowed_by: Option<String>,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct CountHistory<'a> {
    pub(crate) clickhouse: &'a ClickHouseClient,
    pub(crate) kept: &'a KeptCounts,
}

impl CountHistory<'_> {
    /// What is normal for a window that ends at `window_end`. `None` for one that no earlier
    /// week can be compared with: it is never judged.
    pub(crate) async fn read(
        &self,
        counted: &CountedTelemetry,
        window_end: DateTime<Utc>,
        window_seconds: i64,
        settings: &AnomalySettings,
    ) -> Result<Option<Normal<CountBaseline>>, ClickHouseError> {
        let plan = WindowPlan::new(window_end, window_seconds, settings.window_days);
        let Some((from, to)) = plan.reach() else {
            return Ok(None);
        };
        let last_day = (to - ChronoDuration::milliseconds(1)).date_naive();
        let first_kept = kept_since(Utc::now());
        // The rollups drop their oldest days: what is read of those can change within the hour.
        let is_settled = from.date_naive() >= first_kept;
        let in_rollup = self
            .read_windows(
                &rollup_statement(counted, &plan, from, last_day),
                is_settled,
            )
            .await?;
        let heard_since = if plan.reaches_history(&in_rollup) {
            None
        } else {
            match self.first_heard(counted, last_day, first_kept).await? {
                Some(day) => Some(day),
                // The services have sent nothing yet.
                None => return Ok(Some(Normal::StillLearned)),
            }
        };
        let in_rows = match &counted.narrowed_by {
            Some(narrowed_by) => {
                let statement = rows_statement(counted, narrowed_by, &plan);
                Some(self.read_windows(&statement, true).await?)
            }
            None => None,
        };
        let (plan, counts) = match &in_rows {
            Some(in_rows) => (plan.with_rows_kept(&in_rollup, in_rows), in_rows),
            None => (plan, &in_rollup),
        };
        let baseline = plan.summarize(counts, heard_since, settings.min_samples);
        Ok(Some(match baseline {
            Some(baseline) if baseline.is_reliable => Normal::Known(baseline),
            _ => Normal::StillLearned,
        }))
    }

    async fn read_windows(
        &self,
        statement: &str,
        is_settled: bool,
    ) -> Result<Arc<WindowCounts>, ClickHouseError> {
        let key = format!("{}\n{statement}", self.clickhouse.database());
        if let Some(kept) = self.kept.windows.get(&key) {
            return Ok(kept);
        }
        let rows = self.clickhouse.query_json_rows::<Value>(statement).await?;
        let counts = rows.iter().filter_map(|row| {
            let window = json_f64(row.get("windowIndex"))?;
            Some((window as i64, json_f64(row.get("counted"))?))
        });
        let counts: Arc<WindowCounts> = Arc::new(counts.collect());
        if is_settled {
            self.kept
                .windows
                .keep(&key, &counts, counts.len(), KEPT_FOR);
        }
        Ok(counts)
    }

    /// The first day anything of the services is known of. Asked only when the oldest week holds
    /// nothing: a service that has been quiet through the weeks is not new.
    async fn first_heard(
        &self,
        counted: &CountedTelemetry,
        last_day: NaiveDate,
        first_kept: NaiveDate,
    ) -> Result<Option<NaiveDate>, ClickHouseError> {
        let CountedTelemetry { rollup, scope, .. } = counted;
        let statement = format!(
            "SELECT count() AS found, toString(min(toDate(day))) AS firstDay FROM {rollup} \
             WHERE {scope} AND day <= toDate('{last_day}') {READ_LIMITS}"
        );
        let key = format!("{}\n{statement}", self.clickhouse.database());
        if let Some(kept) = self.kept.first_heard.get(&key) {
            return Ok(*kept);
        }
        let rows = self.clickhouse.query_json_rows::<Value>(&statement).await?;
        let first_day = rows.first().and_then(|row| {
            json_f64(row.get("found")).filter(|found| *found > 0.0)?;
            row.get("firstDay")?.as_str()?.parse().ok()
        });
        // The day moves on when the rollup drops it. Nothing heard by a day that is past holds.
        if first_day.is_none_or(|day| day >= first_kept) {
            let first_day = Arc::new(first_day);
            self.kept.first_heard.keep(&key, &first_day, 1, KEPT_FOR);
        }
        Ok(first_day)
    }
}

/// Every minute the services sent anything is in a window, with the 0 of what is not counted:
/// that is how a week is known to have history though nothing in it matched.
fn rollup_statement(
    counted: &CountedTelemetry,
    plan: &WindowPlan,
    from: DateTime<Utc>,
    last_day: NaiveDate,
) -> String {
    let CountedTelemetry {
        rollup, sum, scope, ..
    } = counted;
    let hours: Vec<String> = plan
        .hours_of_week()
        .into_iter()
        .map(|hour| super::hour_baseline::stored_hour(hour).to_string())
        .collect();
    // The hour of the day is worked back from the stored number: Monday's are past 231.
    format!(
        "SELECT intDiv(toUInt32(toDate(day)) * 1440 \
                + (((hourOfWeek + 24) % 256) % 24) * 60 + minuteOfHour, {}) AS windowIndex, \
                {sum} AS counted \
         FROM {rollup} \
         WHERE {scope} AND hourOfWeek IN ({}) \
           AND day >= toDate('{}') AND day <= toDate('{last_day}') \
         GROUP BY windowIndex {READ_LIMITS}",
        plan.window_minutes,
        hours.join(", "),
        from.date_naive(),
    )
}

fn rows_statement(counted: &CountedTelemetry, narrowed_by: &str, plan: &WindowPlan) -> String {
    let CountedTelemetry {
        scope, rows, time, ..
    } = counted;
    let weeks: Vec<String> = plan
        .week_ranges()
        .into_iter()
        .map(|(from, to)| format!("({time} >= {} AND {time} < {})", ch_ts(from), ch_ts(to)))
        .collect();
    format!(
        "SELECT intDiv(toUnixTimestamp({time}), {}) AS windowIndex, \
                countIf({narrowed_by}) AS counted \
         FROM {rows} WHERE {scope} AND ({}) GROUP BY windowIndex {READ_LIMITS}",
        plan.window_minutes * 60,
        weeks.join(" OR "),
    )
}
