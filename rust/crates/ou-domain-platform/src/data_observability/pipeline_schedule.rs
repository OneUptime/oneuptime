//! When a pipeline is late, and how a running run compares with its typical
//! run (Node's `Types/DataObservability/DataPipelineSchedule`), as the
//! five-minute check reads them.
//!
//! A pipeline is late once no run has started for its expected interval plus
//! a quarter of it, and at least fifteen minutes more; one not started for
//! thirty days is retired. A run is compared with the pipeline's typical run,
//! counted as at least a minute, to two decimals.

use chrono::{DateTime, Utc};

/// The completed runs, or starts, before either is learned (`MIN_RUNS_TO_LEARN`).
pub const MIN_RUNS_TO_LEARN: usize = 5;

/// The completed runs the typical duration is the median of (`RUNS_FOR_TYPICAL_DURATION`).
pub const RUNS_FOR_TYPICAL_DURATION: usize = 20;

/// The runs whose starts the expected interval is learned from (`RUNS_FOR_EXPECTED_INTERVAL`).
pub const RUNS_FOR_EXPECTED_INTERVAL: usize = 50;

/// The least a typical run is counted as (`MIN_TYPICAL_DURATION_IN_SECONDS`).
pub const MIN_TYPICAL_DURATION_IN_SECONDS: i64 = 60;

/// The least slack past the expected interval before a pipeline is late
/// (`MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS`).
pub const MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS: i64 = 15 * 60;

/// A run still going after this long is taken as abandoned
/// (`MAX_RUNNING_WATCH_IN_SECONDS`): a week.
pub const MAX_RUNNING_WATCH_IN_SECONDS: i64 = 7 * 24 * 60 * 60;

/// A pipeline not started for this long is retired
/// (`MAX_LATENESS_WATCH_IN_SECONDS`): thirty days.
pub const MAX_LATENESS_WATCH_IN_SECONDS: i64 = 30 * 24 * 60 * 60;

/// Whether a pipeline's next run is late (`DataPipelineTimeliness`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataPipelineTimeliness {
    /// Its next run is not due yet.
    OnTime,
    /// Its next run is past due.
    Late,
    /// No schedule to judge by.
    Unknown,
}

/// A pipeline's lateness (`DataPipelineLateness`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataPipelineLateness {
    /// On time, late or unknown.
    pub timeliness: DataPipelineTimeliness,
    /// When it becomes late without a new run.
    pub late_at: Option<DateTime<Utc>>,
    /// How long it has been late, in seconds; 0 when it is not.
    pub overdue_by_seconds: i64,
}

/// When a pipeline becomes late without a new run: its expected interval
/// after its last start, plus a quarter of it and at least fifteen minutes
/// (`getDataPipelineLateAt`). None while it has no schedule to judge by.
pub fn data_pipeline_late_at(
    last_run_started_at: Option<DateTime<Utc>>,
    expected_run_interval_in_seconds: Option<i64>,
) -> Option<DateTime<Utc>> {
    let last_start = last_run_started_at?;
    let interval = expected_run_interval_in_seconds.filter(|interval| *interval > 0)?;
    // A quarter of an interval in whole seconds is a whole number of
    // milliseconds, as JavaScript's sum of the two comes to.
    let slack_ms = (interval * 250).max(MIN_PIPELINE_LATENESS_SLACK_IN_SECONDS * 1000);
    DateTime::<Utc>::from_timestamp_millis(
        last_start.timestamp_millis() + interval * 1000 + slack_ms,
    )
}

/// A pipeline's lateness now (`getDataPipelineLateness`).
pub fn data_pipeline_lateness(
    last_run_started_at: Option<DateTime<Utc>>,
    expected_run_interval_in_seconds: Option<i64>,
    now: DateTime<Utc>,
) -> DataPipelineLateness {
    let unknown = DataPipelineLateness {
        timeliness: DataPipelineTimeliness::Unknown,
        late_at: None,
        overdue_by_seconds: 0,
    };
    let (Some(late_at), Some(last_start)) = (
        data_pipeline_late_at(last_run_started_at, expected_run_interval_in_seconds),
        last_run_started_at,
    ) else {
        return unknown;
    };
    let now_ms = now.timestamp_millis();
    if now_ms - last_start.timestamp_millis() > MAX_LATENESS_WATCH_IN_SECONDS * 1000 {
        return unknown;
    }
    let overdue_by_seconds = (now_ms - late_at.timestamp_millis())
        .div_euclid(1000)
        .max(0);
    DataPipelineLateness {
        timeliness: if overdue_by_seconds > 0 {
            DataPipelineTimeliness::Late
        } else {
            DataPipelineTimeliness::OnTime
        },
        late_at: Some(late_at),
        overdue_by_seconds,
    }
}

/// How a run's duration compares with the typical one, to two decimals; none
/// while that is not known (`getDurationRatio`).
pub fn duration_ratio(
    duration_in_seconds: i64,
    typical_duration_in_seconds: Option<i64>,
) -> Option<f64> {
    let typical = typical_duration_in_seconds?;
    if duration_in_seconds < 0 {
        return None;
    }
    let typical = typical.max(MIN_TYPICAL_DURATION_IN_SECONDS) as f64;
    Some((duration_in_seconds as f64 / typical * 100.0).round() / 100.0)
}

/// The median of the latest completed runs' durations (`getTypicalDurationInSeconds`); none until
/// there are [`MIN_RUNS_TO_LEARN`].
pub fn typical_duration_in_seconds(durations_in_seconds: &[i64]) -> Option<i64> {
    let mut durations: Vec<i64> = durations_in_seconds
        .iter()
        .copied()
        .filter(|duration| *duration >= 0)
        .take(RUNS_FOR_TYPICAL_DURATION)
        .collect();
    if durations.len() < MIN_RUNS_TO_LEARN {
        return None;
    }
    durations.sort_unstable();
    let mid = durations.len() / 2;
    Some(if durations.len() % 2 == 1 {
        durations[mid]
    } else {
        // Non-negative integer midpoint rounded half up, matching JavaScript's `Math.round`.
        (durations[mid - 1] + durations[mid] + 1) / 2
    })
}

/// The longest gap between the latest starts but a one-off (`getExpectedIntervalInSeconds`); none
/// until there are [`MIN_RUNS_TO_LEARN`], or when all runs started at the same millisecond.
pub fn expected_interval_in_seconds(start_times: &[DateTime<Utc>]) -> Option<i64> {
    let mut starts: Vec<i64> = start_times.iter().map(DateTime::timestamp_millis).collect();
    starts.sort_unstable_by(|a, b| b.cmp(a));
    starts.truncate(RUNS_FOR_EXPECTED_INTERVAL);
    if starts.len() < MIN_RUNS_TO_LEARN {
        return None;
    }
    let mut gaps: Vec<i64> = starts.windows(2).map(|pair| pair[0] - pair[1]).collect();
    gaps.sort_unstable_by(|a, b| b.cmp(a));
    let interval_ms = gaps.get(1).copied().unwrap_or(0);
    if interval_ms > 0 {
        Some((interval_ms + 500) / 1000)
    } else {
        None
    }
}

/// Whether a run ends a stop of the pipeline's circuit breaker (`isCircuitBreakerStopEndedBy`):
/// it started after the stop.
pub fn is_circuit_breaker_stop_ended_by(
    stopped_at: Option<DateTime<Utc>>,
    run_started_at: DateTime<Utc>,
) -> bool {
    stopped_at.is_some_and(|stopped| run_started_at.timestamp_millis() > stopped.timestamp_millis())
}
