//! Reads what is normal for an hour of a query of a metric (Node's `MetricBaselineService`).
//!
//! An average, a minimum, a maximum or a percentile of a plain metric is on the scale of its
//! samples, so a query of all of the metric is judged by the hourly rollup of them. The rollup
//! knows no attribute, a sum or a count grows with the samples of a data point, and a percentile
//! of a histogram that Prometheus scraped is a time where its samples are counts: a query that is
//! narrowed or grouped, or is one of those, is read back itself, a series at a time, on the same
//! hour of the earlier days. A series whose rows are not kept for two weeks can never have its
//! own baseline, so the rollup judges it where that is on its scale. So is a query of what
//! OneUptime measures of incidents and alerts, which the rollup does not have.

use super::hour_baseline::{
    from_stored_hour, keeps_weeks_needed, BaselineWindow, DayRow, EarlierSamples, HourBaseline,
    JudgedHour,
};
use super::kept_reads::KeptReads;
use super::payload::Normal;
use crate::grouping::{compute_series_fingerprint, WHOLE_MONITOR_FINGERPRINT};
use crate::infra_scoping::{
    ch_quote, ch_ts, distribution_metric_select, scalar_metric_select, table_of_metric,
    FinishedPods, MetricRows,
};
use crate::telemetry_monitor::json_f64;
use chrono::{DateTime, Duration as ChronoDuration, NaiveDate, Utc};
use ou_db_ch::{
    is_classic_histogram_bucket_name, is_mutable_metric_name, ClickHouseClient, ClickHouseError,
};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A read of a metric's own rows has a whole answer within this time or none, and one that has
/// none is left for a while: it would outgrow its time at every check.
const READ_LIMITS: &str = "SETTINGS max_execution_time = 45, timeout_overflow_mode = 'throw'";
const KEPT_WHEN_FAILED: Duration = Duration::from_secs(300);

/// The hours a check judges stay in use for an hour and its window.
const KEPT_FOR: Duration = Duration::from_secs(3_600);

/// The longest data point that is compared with an hour, in minutes.
const LONGEST_DATA_POINT: f64 = 60.0;

/// The most series a baseline is read of one by one: a read grows with them.
pub(crate) const MAX_SERIES: usize = 5_000;

/// The baselines of the earlier days of an hour, by the statement that read them.
pub(crate) type KeptBaselines = KeptReads<OwnBaselines>;

/// What is known of the rows of a query.
#[derive(Debug)]
pub(crate) enum OwnBaselines {
    /// What they say, a series each.
    Read {
        of_series: BTreeMap<String, HourBaseline>,
        /// Whether a series without a baseline of its own is judged by the samples of all.
        reads_samples: bool,
    },
    /// Nothing is on the scale of the query: it is never judged.
    NeverJudged,
    /// They could not be read. The samples of all say nothing of one series then: a host that is
    /// always busy would read as anomalous beside the others.
    Unread,
}

impl OwnBaselines {
    fn series_count(&self) -> usize {
        match self {
            Self::Read { of_series, .. } => of_series.len(),
            Self::NeverJudged | Self::Unread => 0,
        }
    }
}

/// One hour's baselines of a query: each series' own, and what judges one its own history cannot.
#[derive(Debug, Clone)]
pub(crate) struct SeriesBaselines {
    own: Arc<OwnBaselines>,
    of_all_samples: Option<HourBaseline>,
    /// Whether the earlier weeks were asked for just now and could not be read.
    pub(crate) has_failed: bool,
}

impl SeriesBaselines {
    /// `series` is the fingerprint of one, or [`WHOLE_MONITOR_FINGERPRINT`]. `None` when it is
    /// never judged.
    pub(crate) fn of_series(&self, series: &str) -> Option<Normal<HourBaseline>> {
        let own = match &*self.own {
            OwnBaselines::Read { of_series, .. } => of_series.get(series).copied(),
            OwnBaselines::NeverJudged => return None,
            OwnBaselines::Unread => return Some(Normal::Unread),
        };
        let reliable = [own, self.of_all_samples]
            .into_iter()
            .flatten()
            .find(|baseline| baseline.is_reliable);
        Some(reliable.map_or(Normal::StillLearned, Normal::Known))
    }
}

/// A query of a metric, as its history is read back.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HistoryQuery<'a> {
    pub(crate) project_id: Uuid,
    pub(crate) metric_name: &'a str,
    /// Its services or its monitor, which the rollup knows too.
    pub(crate) entity_clauses: &'a [String],
    /// What else narrows it.
    pub(crate) scope_clauses: &'a [String],
    /// The pods whose rows do not count: the rollup knows none.
    pub(crate) finished_pods: Option<&'a FinishedPods>,
    pub(crate) aggregation: Option<&'a str>,
    /// The attributes it is split into series by, and what the labels of a series call them.
    pub(crate) group_by: &'a [String],
    pub(crate) labels: &'a [String],
    /// How long one of its data points is, in seconds.
    pub(crate) data_point_secs: i64,
    /// How many series it has.
    pub(crate) series: usize,
    /// Whether the rollup's samples are never its own: other steps of the monitor write to the
    /// same metric.
    pub(crate) reads_only_own_rows: bool,
    /// How long the window is that the check judges.
    pub(crate) window: Duration,
}

/// Where the baseline of a query comes from (`MetricHourBaseline.getSource`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Source {
    /// The hourly rollup of the metric's samples.
    Samples,
    /// The query's own rows.
    Rows,
    /// Nothing is on its scale: it is not judged.
    Nothing,
}

impl HistoryQuery<'_> {
    fn is_total(&self) -> bool {
        self.aggregation.is_some_and(|aggregation| {
            aggregation.eq_ignore_ascii_case("Sum") || aggregation.eq_ignore_ascii_case("Count")
        })
    }

    fn is_percentile(&self) -> bool {
        self.aggregation.is_some_and(|aggregation| {
            aggregation
                .strip_prefix(['P', 'p'])
                .is_some_and(|level| level.parse::<f64>().is_ok())
        })
    }

    /// Whether the hourly rollup has the metric's samples. What is corrected after it was
    /// written is not in it.
    fn is_in_rollup(&self) -> bool {
        !is_mutable_metric_name(self.metric_name)
    }

    fn minutes_per_point(&self) -> f64 {
        self.data_point_secs as f64 / 60.0
    }

    /// Whether one of its data points can be compared with one sample of the metric.
    fn is_on_scale_of_samples(&self, is_distribution: bool) -> bool {
        let is_of_buckets =
            self.is_percentile() && is_classic_histogram_bucket_name(self.metric_name);
        !self.is_total() && !is_distribution && !is_of_buckets && self.is_in_rollup()
    }

    fn source(&self, is_distribution: bool) -> Source {
        let is_on_scale_of_samples = self.is_on_scale_of_samples(is_distribution);
        let is_narrowed = !self.scope_clauses.is_empty()
            || !self.group_by.is_empty()
            || self.finished_pods.is_some();
        if is_on_scale_of_samples && !is_narrowed {
            return Source::Samples;
        }
        // Only its buckets could say a percentile of a histogram.
        let cannot_be_read = (is_distribution && self.is_percentile())
            || self.minutes_per_point() > LONGEST_DATA_POINT
            || self.series > MAX_SERIES;
        match (cannot_be_read, is_on_scale_of_samples) {
            (false, _) => Source::Rows,
            (true, true) => Source::Samples,
            (true, false) => Source::Nothing,
        }
    }

    /// The metric and the services of the query, in any of the tables of metrics.
    fn metric_clauses(&self) -> Vec<String> {
        let project = format!("projectId = {}", ch_quote(&self.project_id.to_string()));
        let name = format!("name = {}", ch_quote(self.metric_name));
        [&[project, name], self.entity_clauses].concat()
    }
}

/// What reads the history of metrics, and keeps what it read.
#[derive(Debug, Clone, Copy)]
pub(crate) struct MetricHistory<'a> {
    pub(crate) clickhouse: &'a ClickHouseClient,
    pub(crate) kept: &'a KeptBaselines,
}

impl MetricHistory<'_> {
    /// What is normal for the series of `query` in the hour `judged`.
    pub(crate) async fn read(
        &self,
        query: &HistoryQuery<'_>,
        judged: JudgedHour,
        window: BaselineWindow,
    ) -> Result<SeriesBaselines, ClickHouseError> {
        let (own, has_failed) = self.read_own(query, judged, window).await?;
        let of_all_samples = match &*own {
            OwnBaselines::Read {
                reads_samples: true,
                ..
            } => self.read_samples(query, judged, window).await?,
            _ => None,
        };
        Ok(SeriesBaselines {
            own,
            of_all_samples,
            has_failed,
        })
    }

    /// The baselines of the query's own rows, and whether they could not be read just now.
    async fn read_own(
        &self,
        query: &HistoryQuery<'_>,
        judged: JudgedHour,
        window: BaselineWindow,
    ) -> Result<(Arc<OwnBaselines>, bool), ClickHouseError> {
        // The rows of the window are in the statement, and what they are judged with is not.
        let statement = rows_statement(query, judged, window);
        let key = format!(
            "{}\n{statement}\n{window:?} {}",
            self.clickhouse.database(),
            query.reads_only_own_rows
        );
        if let Some(kept) = self.kept.get(&key) {
            return Ok((kept, false));
        }
        let is_distribution = query.is_in_rollup() && self.is_distribution(query, judged).await?;
        let source = query.source(is_distribution);
        let may_read_samples =
            query.is_on_scale_of_samples(is_distribution) && !query.reads_only_own_rows;
        if source != Source::Rows {
            let own = Arc::new(if source == Source::Samples && may_read_samples {
                OwnBaselines::Read {
                    of_series: BTreeMap::new(),
                    reads_samples: true,
                }
            } else {
                OwnBaselines::NeverJudged
            });
            self.kept.keep(&key, &own, 1, KEPT_FOR);
            return Ok((own, false));
        }
        match self.clickhouse.query_json_rows::<Value>(&statement).await {
            Ok(rows) => {
                let own = own_baselines(&rows, query, judged, window, may_read_samples);
                let own = Arc::new(own);
                let lasts = KEPT_FOR + query.window;
                self.kept.keep(&key, &own, own.series_count(), lasts);
                Ok((own, false))
            }
            Err(error) => {
                tracing::warn!(
                    project_id = %query.project_id,
                    metric = query.metric_name,
                    %error,
                    "the earlier weeks of a metric could not be read"
                );
                let own = Arc::new(OwnBaselines::Unread);
                self.kept.keep(&key, &own, 1, KEPT_WHEN_FAILED);
                Ok((own, true))
            }
        }
    }

    /// Whether the metric's rows are histograms or summaries, from one of the judged hour: a
    /// metric keeps its type.
    async fn is_distribution(
        &self,
        query: &HistoryQuery<'_>,
        judged: JudgedHour,
    ) -> Result<bool, ClickHouseError> {
        let Some(from) = hour_start(judged) else {
            return Ok(false);
        };
        let sql = format!(
            "SELECT metricPointType AS pointType FROM MetricItemV3 \
             WHERE {} AND isNotNull(metricPointType) AND {} LIMIT 1",
            query.metric_clauses().join(" AND "),
            in_hour_from(from),
        );
        let rows = self.clickhouse.query_json_rows::<Value>(&sql).await?;
        let point_type = rows.first().and_then(|row| row.get("pointType")?.as_str());
        Ok(matches!(
            point_type,
            Some("Histogram" | "ExponentialHistogram" | "Summary")
        ))
    }

    /// The hour of all the metric's samples, from the hourly rollup
    /// (`MetricBaselineService.getCellBaseline`).
    async fn read_samples(
        &self,
        query: &HistoryQuery<'_>,
        judged: JudgedHour,
        window: BaselineWindow,
    ) -> Result<Option<HourBaseline>, ClickHouseError> {
        let metric = query.metric_clauses().join(" AND ");
        let judged_day = format!("toDate('{}')", judged.day);
        let since = format!("day >= {judged_day} - INTERVAL {} DAY", window.days);
        let cell = format!(
            "SELECT countMerge(sampleCountState) AS samples, avgMerge(meanState) AS mean, \
                    stddevPopMerge(stddevState) AS stddev \
             FROM MetricBaselineHourly \
             WHERE {metric} AND hourOfWeek = {} AND {since} AND day < {judged_day}",
            judged.in_rollup(),
        );
        let hours = judged.of_every_day_in_rollup().map(|hour| hour.to_string());
        let days = format!(
            "SELECT toString(toDate(day)) AS rowDay, hourOfWeek, \
                    countMerge(sampleCountState) AS samples, avgMerge(meanState) AS mean, \
                    minMerge(minObsState) AS lowest, maxMerge(maxObsState) AS highest \
             FROM MetricBaselineHourly \
             WHERE {metric} AND hourOfWeek IN ({}) AND {since} \
             GROUP BY rowDay, hourOfWeek",
            hours.join(", "),
        );
        let (cell, days) = tokio::try_join!(
            self.clickhouse.query_json_rows::<Value>(&cell),
            self.clickhouse.query_json_rows::<Value>(&days),
        )?;
        let Some(cell) = cell.first().filter(|cell| number(cell, "samples") > 0.0) else {
            return Ok(None);
        };
        let days: Vec<DayRow> = days
            .iter()
            .filter_map(|row| {
                let hour_of_week = from_stored_hour(number(row, "hourOfWeek") as u32);
                day_row(row, |day| JudgedHour { day, hour_of_week })
            })
            .collect();
        let earlier = EarlierSamples {
            count: number(cell, "samples"),
            mean: number(cell, "mean"),
            stddev: number(cell, "stddev"),
        };
        Ok(Some(HourBaseline::of_samples(
            earlier, &days, judged, window,
        )))
    }
}

/// The query's data points in the judged hour of the day, on every earlier day of the window,
/// as one row a day and a series (`MetricBaselineService.getDataPointRows`).
fn rows_statement(query: &HistoryQuery<'_>, judged: JudgedHour, window: BaselineWindow) -> String {
    let starts = judged.earlier_starts(window.days);
    let hours: Vec<String> = starts.iter().copied().map(in_hour_from).collect();
    let mut clauses = query.metric_clauses();
    clauses.extend(query.scope_clauses.iter().cloned());
    let in_hours = format!("({})", hours.join(" OR "));
    clauses.extend(
        query
            .finished_pods
            .map(|pods| pods.left_out_of_hours(&in_hours)),
    );
    clauses.push("retentionDate >= now()".to_string());
    let bucket_secs = Some(query.data_point_secs);
    // Every data point has a time of its own.
    let now = DateTime::<Utc>::UNIX_EPOCH;
    let (metric, aggregation, group_by) = (query.metric_name, query.aggregation, query.group_by);
    let data_points = if query.is_in_rollup() {
        let rows = MetricRows {
            metric_name: metric,
            conditions: &clauses,
            starts: &starts,
            lasting: ChronoDuration::hours(1),
            only_latest: false,
        };
        distribution_metric_select(&rows, aggregation, group_by, bucket_secs, now, true)
    } else {
        clauses.push(in_hours);
        let table = table_of_metric(query.project_id, metric);
        scalar_metric_select(
            &table,
            &clauses,
            aggregation,
            group_by,
            bucket_secs,
            now,
            true,
        )
    };
    let series: String = (0..query.group_by.len())
        .map(|index| format!(", g_{index}"))
        .collect();
    format!(
        "SELECT toString(toDate(fromUnixTimestamp64Milli(bucketMs, 'UTC'))) AS rowDay{series}, \
                count(aggVal) AS samples, avg(aggVal) AS mean, varPop(aggVal) AS variance, \
                min(aggVal) AS lowest, max(aggVal) AS highest, max(keptUntil) AS rowsKeptUntil \
         FROM ({data_points}) WHERE isFinite(aggVal) GROUP BY rowDay{series} {READ_LIMITS}"
    )
}

fn own_baselines(
    rows: &[Value],
    query: &HistoryQuery<'_>,
    judged: JudgedHour,
    window: BaselineWindow,
    may_read_samples: bool,
) -> OwnBaselines {
    let mut days_of: BTreeMap<String, Vec<DayRow>> = BTreeMap::new();
    for row in rows {
        // Every row is of the same hour of its day.
        let Some(day) = day_row(row, |day| {
            let start = day.and_time(chrono::NaiveTime::MIN).and_utc();
            let hour = ChronoDuration::hours(i64::from(judged.hour_of_week % 24));
            JudgedHour::of(start + hour)
        }) else {
            continue;
        };
        days_of
            .entry(series_of(row, query.labels))
            .or_default()
            .push(day);
    }
    let mut of_series = BTreeMap::new();
    let mut reads_samples = false;
    for (series, days) in days_of {
        let baseline =
            HourBaseline::of_data_points(&days, judged, window, query.minutes_per_point());
        let is_reliable = baseline.is_some_and(|baseline| baseline.is_reliable);
        // One that cannot hold the weeks it takes is judged by all samples, not left to learn.
        reads_samples |= may_read_samples && !is_reliable && !keeps_weeks_needed(&days, window);
        of_series.extend(baseline.map(|baseline| (series, baseline)));
    }
    OwnBaselines::Read {
        of_series,
        reads_samples,
    }
}

/// The fingerprint the series of a row has among the data points that are judged.
fn series_of(row: &Value, labels: &[String]) -> String {
    if labels.is_empty() {
        return WHOLE_MONITOR_FINGERPRINT.to_string();
    }
    let value = |index: usize| row.get(format!("g_{index}")).and_then(Value::as_str);
    let labels: Map<String, Value> = labels
        .iter()
        .enumerate()
        .filter_map(|(index, label)| Some((label.clone(), value(index)?.into())))
        .collect();
    compute_series_fingerprint(&labels)
}

fn day_row(row: &Value, hour_of: impl Fn(NaiveDate) -> JudgedHour) -> Option<DayRow> {
    let day: NaiveDate = row.get("rowDay")?.as_str()?.parse().ok()?;
    let kept_until = number(row, "rowsKeptUntil");
    Some(DayRow {
        hour: hour_of(day),
        samples: number(row, "samples"),
        mean: number(row, "mean"),
        lowest: number(row, "lowest"),
        highest: number(row, "highest"),
        variance: number(row, "variance"),
        kept_until: DateTime::from_timestamp(kept_until as i64, 0).filter(|_| kept_until > 0.0),
    })
}

fn hour_start(hour: JudgedHour) -> Option<DateTime<Utc>> {
    Some(
        hour.day
            .and_hms_opt(hour.hour_of_week % 24, 0, 0)?
            .and_utc(),
    )
}

fn in_hour_from(start: DateTime<Utc>) -> String {
    let end = start + ChronoDuration::hours(1);
    format!("(time >= {} AND time < {})", ch_ts(start), ch_ts(end))
}

fn number(row: &Value, name: &str) -> f64 {
    let number = json_f64(row.get(name));
    number.filter(|number| number.is_finite()).unwrap_or(0.0)
}
