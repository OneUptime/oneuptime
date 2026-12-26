//! What a metric is like at this hour of the week, learned from its earlier weeks
//! (`MetricBaselineService`, `Utils/Monitor/MetricHourBaseline.ts`): its mean and spread, with how
//! far its level moves from one week to the next added to the spread. What judges whether a value
//! is normal for a metric at that time.
//!
//! A plain metric is read from the hourly rollup `MetricBaselineHourly`. Of a histogram that holds
//! the sum of each point, which is on no scale of its average: one is read from its own points, a
//! minute at a time, as the monitors read it.
//!
//! These are raw reads of a project, which no permission narrows: the caller of these functions
//! holds whoever it reads for to what they may read ([`crate::AnalyticsApiState::read_scope_of`]).

use chrono::{DateTime, Datelike, Days, Duration, NaiveDate, Timelike, Utc};
use ou_db_ch::{
    distribution_aware_aggregation_expression, format_clickhouse_datetime64, measured_rows,
    AggregationType, ChParamType, ClickHouseClient, ClickHouseError, MeasuredFigure,
    MeasuredPoints, MeasuredSteps, ParamOptions, QueryGuardrailTier, QuerySettings, Statement,
    DISTRIBUTION_POINT_TYPES, METRIC_ROW_HAS_RECORDED_VALUE_SQL,
};
use ou_model_hooks::metric_name::stored_metric_name;
use serde_json::{Map, Value};

use crate::telemetry_api::json_to_f64;

/// The fewest samples of an hour it is judged on (`DEFAULT_MIN_SAMPLES`).
pub const MIN_SAMPLES: f64 = 5.0;
/// How many days back a baseline reads when none is named, and at most.
pub const DEFAULT_WINDOW_DAYS: u32 = 14;
pub const MAX_WINDOW_DAYS: u32 = 90;

/// How many earlier weeks of an hour a baseline asks for.
const WEEKS_NEEDED: u32 = 2;
/// How much of a mean is the rounding of its sum of squares, not a spread.
const ROUNDING_SHARE: f64 = 1e-9;
/// A median absolute deviation as the standard deviation of a normal.
const MEDIAN_TO_SIGMA: f64 = 1.4826;

/// Whose metric: the project's, and one service's, host's or monitor's of it when named.
#[derive(Debug, Clone, Copy)]
pub struct MetricOf<'a> {
    /// The project.
    pub project_id: &'a str,
    /// The metric's name.
    pub metric: &'a str,
    /// The service, host or monitor it is of; every one when none is named.
    pub entity_id: Option<&'a str>,
}

/// What an hour of the week is like for a metric (`BaselineSummary`).
#[derive(Debug, Clone, PartialEq)]
pub struct HourBaseline {
    /// How many samples of earlier weeks it is learned from.
    pub sample_count: f64,
    /// Their mean.
    pub mean: f64,
    /// Their spread, with how far the metric's level moves between weeks.
    pub stddev: f64,
    /// Their median.
    pub median: f64,
    /// Their 95th percentile.
    pub p95: f64,
    /// Whether there are weeks and samples enough to judge by.
    pub is_reliable: bool,
    /// Every earlier sample held one value, and the hour's own have left it.
    pub left_flat_history: bool,
}

impl HourBaseline {
    /// The range a value is normal in, `sigmas` spreads around the mean (`getBand`): lowest and
    /// highest. None when the metric never changed, since any value would be outside it.
    pub fn band(&self, sigmas: f64) -> Option<(f64, f64)> {
        if !self.stddev.is_finite() {
            return None;
        }
        let reach = if self.stddev > 0.0 {
            sigmas * self.stddev
        } else if self.left_flat_history {
            self.mean.abs() * ROUNDING_SHARE
        } else {
            return None;
        };
        Some((self.mean - reach, self.mean + reach))
    }
}

/// The hour of the week `at` is in, from 0 at Monday midnight UTC to 167.
pub fn hour_of_week(at: DateTime<Utc>) -> u32 {
    at.weekday().num_days_from_monday() * 24 + at.hour()
}

/// An hour of the week as the rollup stores it: ClickHouse's `toUInt8` wraps Monday's.
const fn stored_hour(hour: u32) -> u32 {
    (hour + 256 - 24) % 256
}

/// One hour of one day, as the rollup folds it.
#[derive(Debug, Clone, PartialEq)]
struct DayRow {
    day: NaiveDate,
    hour_of_week: u32,
    sample_count: f64,
    mean: f64,
    min: f64,
    max: f64,
}

/// What the numbers of a metric are, which says what its average can be held against.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricNumbers {
    /// Samples, as those of a gauge.
    Samples,
    /// Histograms or summaries: an average is that of what they measured.
    Measurements,
    /// A counter that only grows: its total is always above what it was a week ago.
    RunningTotal,
}

/// What the numbers of a metric are, of which the time from `judged` until `at` is judged: those of
/// its points in that time or, when there are none, of one in the `window_days` days before.
pub async fn numbers_of(
    client: &ClickHouseClient,
    of: MetricOf<'_>,
    (judged, at): (DateTime<Utc>, DateTime<Utc>),
    window_days: u32,
) -> Result<MetricNumbers, ClickHouseError> {
    let window = Duration::days(i64::from(window_days.min(MAX_WINDOW_DAYS)));
    for (from, most) in [(judged, ""), (at - window, " LIMIT 1")] {
        let mut stmt = Statement::from_sql(format!(
            "SELECT count() AS points, \
             countIf(ifNull(metricPointType, '') IN ('{}')) AS measurements, \
             countIf(ifNull(isMonotonic, false) \
                 AND ifNull(aggregationTemporality, '') = 'Cumulative') AS totals \
             FROM (SELECT metricPointType, isMonotonic, aggregationTemporality",
            DISTRIBUTION_POINT_TYPES.join("', '")
        ));
        push_source(&mut stmt, client.database(), "MetricItemV3", of);
        for (bound, time) in [(" AND time >= ", from), (" AND time <= ", at)] {
            stmt.push_sql(bound);
            stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(time));
        }
        stmt.push_sql(&format!("{most})"));
        let rows = client
            .query_statement_json_values(&stmt, &read_settings())
            .await?;
        let count = |of: &str| json_to_f64(rows.first().and_then(|row| row.get(of)));
        if count("measurements") > 0.0 {
            return Ok(MetricNumbers::Measurements);
        }
        if count("totals") > 0.0 {
            return Ok(MetricNumbers::RunningTotal);
        }
        if count("points") > 0.0 {
            break;
        }
    }
    Ok(MetricNumbers::Samples)
}

fn read_settings() -> QuerySettings {
    QuerySettings::interactive().with_tier(QueryGuardrailTier::Interactive)
}

/// `FROM` a table of metrics with the project, the metric and the entity it is of.
fn push_source(stmt: &mut Statement, database: &str, table: &str, of: MetricOf<'_>) {
    stmt.push_sql(" FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(&format!(".{table} WHERE "));
    push_metric(stmt, of);
}

fn push_metric(stmt: &mut Statement, of: MetricOf<'_>) {
    stmt.push_sql("projectId = ");
    stmt.push_param(ChParamType::String, of.project_id.to_owned());
    stmt.push_sql(" AND name = ");
    stmt.push_text_param(&stored_metric_name(of.metric), ParamOptions::plain());
    if let Some(entity) = of.entity_id {
        stmt.push_sql(" AND primaryEntityId = ");
        stmt.push_text_param(entity, ParamOptions::plain());
    }
}

/// What `at`'s hour of the week was like for a metric of such `numbers` in the `window_days` days
/// before it (`getBaseline`); none when it has no sample of it.
pub async fn hour_baseline(
    client: &ClickHouseClient,
    of: MetricOf<'_>,
    numbers: MetricNumbers,
    at: DateTime<Utc>,
    window_days: u32,
) -> Result<Option<HourBaseline>, ClickHouseError> {
    let window_days = window_days.min(MAX_WINDOW_DAYS);
    if numbers == MetricNumbers::Measurements {
        measured_hour(client, of, at, window_days).await
    } else {
        sampled_hour(client, of, at, window_days).await
    }
}

/// The hour from the hourly rollup of the metric's samples.
async fn sampled_hour(
    client: &ClickHouseClient,
    of: MetricOf<'_>,
    at: DateTime<Utc>,
    window_days: u32,
) -> Result<Option<HourBaseline>, ClickHouseError> {
    let hour = hour_of_week(at);
    let judged_day = at.date_naive();
    let from = judged_day - Days::new(u64::from(window_days));

    let mut cell = Statement::from_sql(
        "SELECT countMerge(sampleCountState) AS sampleCount, avgMerge(meanState) AS mean, \
         stddevPopMerge(stddevState) AS stddev, quantileBFloat16Merge(0.5)(medianState) AS median, \
         quantileBFloat16Merge(0.95)(p95State) AS p95",
    );
    push_source(&mut cell, client.database(), "MetricBaselineHourly", of);
    cell.push_sql(&format!(
        " AND hourOfWeek = {} AND day >= toDate('{from}') AND day < toDate('{judged_day}')",
        stored_hour(hour)
    ));

    // The same hour of every day: what a move of the level is told by.
    let hours: Vec<String> = (0..7)
        .map(|day| stored_hour(day * 24 + hour % 24).to_string())
        .collect();
    let mut days = Statement::from_sql(
        "SELECT toString(toDate(day)) AS rowDay, hourOfWeek, countMerge(sampleCountState) AS sampleCount, \
         avgMerge(meanState) AS mean, minMerge(minObsState) AS minObserved, maxMerge(maxObsState) AS maxObserved",
    );
    push_source(&mut days, client.database(), "MetricBaselineHourly", of);
    days.push_sql(&format!(
        " AND hourOfWeek IN ({}) AND day >= toDate('{from}') GROUP BY rowDay, hourOfWeek",
        hours.join(", ")
    ));

    let settings = read_settings();
    let (cell, days) = futures::try_join!(
        client.query_statement_json_values(&cell, &settings),
        client.query_statement_json_values(&days, &settings),
    )?;
    let figure = |row: &Map<String, Value>, key: &str| json_to_f64(row.get(key));
    let Some(cell) = cell
        .first()
        .and_then(Value::as_object)
        .filter(|cell| figure(cell, "sampleCount") > 0.0)
    else {
        return Ok(None);
    };
    let rows: Vec<DayRow> = days
        .iter()
        .filter_map(Value::as_object)
        .filter_map(|row| {
            Some(DayRow {
                day: row.get("rowDay")?.as_str()?.parse().ok()?,
                hour_of_week: (figure(row, "hourOfWeek") as u32 + 24) % 256,
                sample_count: figure(row, "sampleCount"),
                mean: figure(row, "mean"),
                min: figure(row, "minObserved"),
                max: figure(row, "maxObserved"),
            })
        })
        .collect();
    let reading = read_hour(&rows, hour, judged_day, figure(cell, "stddev"), window_days);
    Ok(Some(HourBaseline {
        sample_count: figure(cell, "sampleCount"),
        mean: figure(cell, "mean"),
        stddev: reading.stddev,
        median: figure(cell, "median"),
        p95: figure(cell, "p95"),
        is_reliable: reading.is_reliable,
        left_flat_history: reading.left_flat_history,
    }))
}

/// The hour from the points of a histogram or a summary, each minute's average as one sample
/// (`getDataPointRows`).
async fn measured_hour(
    client: &ClickHouseClient,
    of: MetricOf<'_>,
    at: DateTime<Utc>,
    window_days: u32,
) -> Result<Option<HourBaseline>, ClickHouseError> {
    let hour = hour_of_week(at);
    let judged_day = at.date_naive();
    let statement = minutes_by_day(client.database(), of, at, window_days);
    let rows = client
        .query_statement_json_values(&statement, &read_settings())
        .await?;
    let mut days: Vec<DayRow> = Vec::new();
    let mut earlier: Vec<f64> = Vec::new();
    for row in &rows {
        let day = row.get("rowDay").and_then(Value::as_str);
        let day = day.and_then(|day| day.parse::<NaiveDate>().ok());
        let averages = row.get("averages").and_then(Value::as_array);
        let (Some(day), Some(averages)) = (day, averages) else {
            continue;
        };
        let averages: Vec<f64> = averages.iter().map(|one| json_to_f64(Some(one))).collect();
        let day = DayRow {
            day,
            hour_of_week: day.weekday().num_days_from_monday() * 24 + at.hour(),
            sample_count: averages.len() as f64,
            mean: mean_of(&averages),
            min: averages.iter().copied().fold(f64::INFINITY, f64::min),
            max: averages.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        };
        if day.day < judged_day && day.hour_of_week == hour {
            earlier.extend(averages);
        }
        days.push(day);
    }
    if earlier.is_empty() {
        return Ok(None);
    }
    earlier.sort_by(f64::total_cmp);
    let mean = mean_of(&earlier);
    let squares: Vec<f64> = earlier.iter().map(|one| (one - mean).powi(2)).collect();
    let quantile = |level: f64| {
        let place = ((earlier.len() - 1) as f64 * level).round() as usize;
        earlier.get(place).copied().unwrap_or(mean)
    };
    let spread = mean_of(&squares).sqrt();
    let reading = read_hour(&days, hour, judged_day, spread, window_days);
    Ok(Some(HourBaseline {
        sample_count: earlier.len() as f64,
        mean,
        stddev: reading.stddev,
        median: quantile(0.5),
        p95: quantile(0.95),
        is_reliable: reading.is_reliable,
        left_flat_history: reading.left_flat_history,
    }))
}

fn mean_of(values: &[f64]) -> f64 {
    values.iter().sum::<f64>() / values.len() as f64
}

/// The average of what a metric measured in each minute of `at`'s hour and of the same hour of the
/// `window_days` days before it, a row a day. Of a histogram that is sent as running totals that
/// is what a minute has more than the one before it.
fn minutes_by_day(
    database: &str,
    of: MetricOf<'_>,
    at: DateTime<Utc>,
    window_days: u32,
) -> Statement {
    let into_the_hour = Duration::seconds(at.timestamp().rem_euclid(3600))
        + Duration::nanoseconds(i64::from(at.timestamp_subsec_nanos()));
    let starts: Vec<DateTime<Utc>> = (0..=i64::from(window_days))
        .map(|days| at - into_the_hour - Duration::days(days))
        .collect();
    let mut table = Statement::new();
    table.push_identifier(database);
    table.push_sql(".MetricItemV3");
    let mut taken = Statement::from_sql(" AND ");
    push_metric(&mut taken, of);
    taken.push_sql(&format!(
        " AND retentionDate >= now() AND {METRIC_ROW_HAS_RECORDED_VALUE_SQL}"
    ));
    let points = MeasuredPoints::of_each_day(table, &taken, &starts, Duration::hours(1));

    let minute = "toDateTime64(toStartOfMinute(time, 'UTC'), 9, 'UTC')";
    let average = distribution_aware_aggregation_expression(AggregationType::Avg, "value");
    let mut statement = Statement::from_sql(format!(
        "SELECT toString(toDate(minute)) AS rowDay, groupArray(average) AS averages \
         FROM (SELECT {minute} AS minute, {average} AS average FROM "
    ));
    statement.append(&measured_rows(
        &points,
        MeasuredSteps::From(&Statement::from_sql(minute)),
        MeasuredFigure::Average,
        &[],
    ));
    statement.push_sql(" GROUP BY minute) WHERE isFinite(average) GROUP BY rowDay");
    statement
}

/// How many samples a metric's baseline holds in all, and the oldest day of them (`getCoverage`).
pub async fn coverage(
    client: &ClickHouseClient,
    of: MetricOf<'_>,
) -> Result<(f64, Option<NaiveDate>), ClickHouseError> {
    let mut stmt = Statement::from_sql(
        "SELECT countMerge(sampleCountState) AS totalSamples, toString(toDate(min(day))) AS oldestDay",
    );
    push_source(&mut stmt, client.database(), "MetricBaselineHourly", of);
    stmt.push_sql(&format!(
        " AND day >= today() - INTERVAL {MAX_WINDOW_DAYS} DAY"
    ));
    let rows = client
        .query_statement_json_values(&stmt, &read_settings())
        .await?;
    let row = rows.first().and_then(Value::as_object);
    let total = json_to_f64(row.and_then(|row| row.get("totalSamples")));
    let oldest = row
        .and_then(|row| row.get("oldestDay"))
        .and_then(Value::as_str)
        .and_then(|day| day.parse().ok())
        .filter(|_| total > 0.0);
    Ok((total, oldest))
}

/// What the days of an hour say of it (`MetricHourReading`).
struct HourReading {
    stddev: f64,
    is_reliable: bool,
    left_flat_history: bool,
}

fn samples(rows: &[&DayRow]) -> f64 {
    rows.iter().map(|row| row.sample_count).sum()
}

/// Reads an hour from its days (`MetricHourBaseline.read`): the spread measured within the hour,
/// and how far the metric's level moves between weeks, which one week cannot show.
fn read_hour(
    rows: &[DayRow],
    hour_of_week: u32,
    judged_day: NaiveDate,
    measured: f64,
    window_days: u32,
) -> HourReading {
    let earlier: Vec<&DayRow> = rows
        .iter()
        .filter(|row| row.day < judged_day && row.sample_count > 0.0)
        .collect();
    let earlier_hours: Vec<&DayRow> = earlier
        .iter()
        .copied()
        .filter(|row| row.hour_of_week == hour_of_week)
        .collect();
    let own_hours: Vec<&DayRow> = rows
        .iter()
        .filter(|row| row.day >= judged_day && row.hour_of_week == hour_of_week)
        .collect();

    let flat_value = earlier_hours.first().map(|row| row.min).filter(|value| {
        earlier_hours
            .iter()
            .all(|row| row.min == *value && row.max == *value)
    });
    let level = level_variance(&earlier, &earlier_hours);
    // A flat history's measured spread is the rounding of its sum of squares.
    let measured = if flat_value.is_some() { 0.0 } else { measured };
    let stddev = (measured * measured + level).sqrt();
    let weeks_needed = (window_days / 7).clamp(1, WEEKS_NEEDED) as usize;
    HourReading {
        stddev,
        is_reliable: earlier_hours.len() >= weeks_needed
            && samples(&earlier_hours) + samples(&own_hours) >= MIN_SAMPLES,
        left_flat_history: stddev == 0.0
            && flat_value.is_some_and(|value| {
                own_hours
                    .iter()
                    .any(|row| row.min != value || row.max != value)
            }),
    }
}

/// How far an hour's level is from its earlier weeks', as a variance (`getLevelVariance`).
fn level_variance(days: &[&DayRow], hours: &[&DayRow]) -> f64 {
    let count = samples(hours);
    if hours.is_empty() || count <= 0.0 {
        return 0.0;
    }
    let weeks = hours.len() as f64;
    let mean = hours
        .iter()
        .map(|row| row.sample_count * row.mean)
        .sum::<f64>()
        / count;
    let spread_of_weeks = hours
        .iter()
        .map(|row| row.sample_count * (row.mean - mean).powi(2))
        .sum::<f64>()
        / count;
    let moved = level_move(days);
    let between_weeks = match hours.len() {
        1 => 0.0,
        _ => 2.0 / (weeks - 1.0) * spread_of_weeks,
    };
    let variance = (2.0 / weeks * moved * moved).max(between_weeks);
    if variance.sqrt() > mean.abs() * ROUNDING_SHARE {
        variance
    } else {
        0.0
    }
}

/// How far the metric's level moves from a day to the next, beyond what it did the week before
/// (`getLevelMove`).
fn level_move(days: &[&DayRow]) -> f64 {
    // A day's last reading stands for it, as a map keeps it.
    let mean_of = |day: Option<NaiveDate>| {
        let day = day?;
        days.iter()
            .rev()
            .find(|row| row.day == day)
            .map(|row| row.mean)
    };
    let before = |day: NaiveDate, by: u64| day.checked_sub_days(Days::new(by));
    let mut seen: Vec<NaiveDate> = Vec::new();
    let mut differences: Vec<f64> = Vec::new();
    for row in days {
        if seen.contains(&row.day) {
            continue;
        }
        seen.push(row.day);
        if let (Some(mean), Some(yesterday), Some(week_ago), Some(day_before_it)) = (
            mean_of(Some(row.day)),
            mean_of(before(row.day, 1)),
            mean_of(before(row.day, 7)),
            mean_of(before(row.day, 8)),
        ) {
            differences.push((mean - yesterday - (week_ago - day_before_it)).abs());
        }
    }
    differences.sort_by(f64::total_cmp);
    let middle = differences.len() / 2;
    let median = match differences.len() {
        0 => 0.0,
        odd if odd % 2 == 1 => differences[middle],
        _ => (differences[middle - 1] + differences[middle]) / 2.0,
    };
    median * MEDIAN_TO_SIGMA / 2.0
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn row(day: &str, hour_of_week: u32, count: f64, mean: f64, spread: f64) -> Option<DayRow> {
        Some(DayRow {
            day: day.parse().ok()?,
            hour_of_week,
            sample_count: count,
            mean,
            min: mean - spread,
            max: mean + spread,
        })
    }

    #[test]
    fn an_hour_of_the_week_is_stored_as_the_rollup_wraps_it() -> TestResult {
        let monday: DateTime<Utc> = "2026-11-02T03:10:00Z".parse()?;
        let sunday: DateTime<Utc> = "2026-11-08T23:59:59Z".parse()?;
        assert_eq!(hour_of_week(monday), 3);
        assert_eq!(hour_of_week(sunday), 167);
        assert_eq!(stored_hour(0), 232);
        assert_eq!(stored_hour(23), 255);
        assert_eq!(stored_hour(24), 0);
        assert_eq!(stored_hour(167), 143);
        Ok(())
    }

    #[test]
    fn two_earlier_weeks_judge_an_hour_and_one_does_not() -> TestResult {
        let judged: NaiveDate = "2026-11-16".parse()?;
        let rows: Vec<DayRow> = [
            row("2026-11-02", 3, 60.0, 100.0, 5.0),
            row("2026-11-09", 3, 60.0, 110.0, 5.0),
        ]
        .into_iter()
        .flatten()
        .collect();
        let reading = read_hour(&rows, 3, judged, 4.0, 14);
        assert!(reading.is_reliable);
        // The weeks' means are 5 from theirs together: a variance of 2 x 25, beside the hour's 16.
        assert!((reading.stddev - 66f64.sqrt()).abs() < 1e-9);
        let one_week = read_hour(&rows[1..], 3, judged, 4.0, 14);
        assert!(!one_week.is_reliable);
        assert_eq!(one_week.stddev, 4.0);
        Ok(())
    }

    #[test]
    fn a_metric_that_never_changed_has_no_band_until_it_leaves_its_value() -> TestResult {
        let judged: NaiveDate = "2026-11-16".parse()?;
        let flat: Vec<DayRow> = [
            row("2026-11-02", 3, 60.0, 1.0, 0.0),
            row("2026-11-09", 3, 60.0, 1.0, 0.0),
        ]
        .into_iter()
        .flatten()
        .collect();
        let baseline = |reading: &HourReading| HourBaseline {
            sample_count: 120.0,
            mean: 1.0,
            stddev: reading.stddev,
            median: 1.0,
            p95: 1.0,
            is_reliable: reading.is_reliable,
            left_flat_history: reading.left_flat_history,
        };
        let reading = read_hour(&flat, 3, judged, 1e-12, 14);
        assert_eq!(reading.stddev, 0.0);
        assert_eq!(baseline(&reading).band(3.0), None);
        let mut left = flat.clone();
        left.extend(row("2026-11-16", 3, 5.0, 2.0, 0.0));
        let reading = read_hour(&left, 3, judged, 1e-12, 14);
        let (low, high) = baseline(&reading).band(3.0).ok_or("a band")?;
        assert!(low < 1.0 && 1.0 < high && high < 1.000_001);
        Ok(())
    }
}
