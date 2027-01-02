//! What the points of a metric measured in a time, also where they are running totals.
//!
//! An OpenTelemetry SDK sends a histogram as running totals unless it is told otherwise: each
//! point repeats all that was measured since its series began, and so does each bucket that
//! Prometheus counts. Added up as they are, the points of an hour say what a service was like
//! since its start. [`measured_rows`] answers each of those with what it has more than the one
//! before it, and every other point as it is. Points are stored as they were sent: charts,
//! monitors, what is normal for a metric and recording rules all read them through here.

use super::{is_classic_histogram_bucket_name, DISTRIBUTION_POINT_TYPES};
use crate::client::ClickHouseError;
use crate::query::{AggregateRequest, AggregationType, StatementGenerator};
use crate::statement::{format_clickhouse_datetime64, parse_datetime_value, Statement};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};

/// How long before the time asked for points are read too: the last of them says what a series
/// had by then.
const RUNNING_TOTALS_LOOKBACK_MINUTES: i64 = 30;

const DAY_NANOS: i64 = 86_400_000_000_000;
const POINT_TYPE: &str = "ifNull(metricPointType, '')";
/// When the series of a point began, in nanoseconds; 0 where it does not say.
const BEGAN: &str = "ifNull(startTimeUnixNano, 0)";

/// The columns that all points of a series have in common.
const OF_A_SERIES: [&str; 7] = [
    "projectId",
    "name",
    "primaryEntityId",
    "primaryEntityType",
    "attributes",
    "attributeKeys",
    "metricPointType",
];

/// What is kept of a point of a running total, by its place: those after the total only where
/// buckets are read, and the last two only for the lowest and the highest value.
const TIME: u8 = 1;
const COUNT: u8 = 2;
const TOTAL: u8 = 3;
const BUCKETS: u8 = 4;
const SCALE: u8 = 5;
const OFFSET: u8 = 6;
const POSITIVE: u8 = 7;
const ZEROS: u8 = 8;
const NEGATIVE_OFFSET: u8 = 9;
const NEGATIVE: u8 = 10;
const LOWEST: u8 = 11;
const HIGHEST: u8 = 12;

/// What a read works out of the points it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeasuredFigure {
    /// A sum or a number, which is 0 where nothing was measured.
    Total,
    /// An average. Where nothing was measured there is none, nor any of the figures below.
    Average,
    /// The lowest or the highest value.
    Extreme,
    /// A percentile.
    Percentile,
    /// A percentile of a metric that has the name of a Prometheus histogram's buckets.
    PercentileOfBuckets,
}

impl MeasuredFigure {
    /// The figure `aggregation` asks of the metric `name`.
    pub fn of(aggregation: AggregationType, name: &str) -> Self {
        match aggregation {
            AggregationType::Sum | AggregationType::Count => Self::Total,
            AggregationType::Avg => Self::Average,
            AggregationType::Min | AggregationType::Max => Self::Extreme,
            _ if is_classic_histogram_bucket_name(name) => Self::PercentileOfBuckets,
            _ => Self::Percentile,
        }
    }

    /// The columns it is worked out from, which [`measured_rows`] answers beside `time`.
    pub(super) fn columns(self) -> Vec<&'static str> {
        let of_all = ["value", "sum", "count"];
        let own: &[&str] = match self {
            Self::Total | Self::Average => &[],
            Self::Extreme => &["min", "max"],
            Self::Percentile | Self::PercentileOfBuckets => &[
                "metricPointType",
                "attributes",
                "bucketCounts",
                "explicitBounds",
                "scale",
                "positiveOffset",
                "positiveBucketCounts",
                "zeroCount",
                "negativeOffset",
                "negativeBucketCounts",
                "summaryQuantiles",
                "summaryValues",
            ],
        };
        let of_scrape: &[&str] = match self {
            Self::PercentileOfBuckets => &["primaryEntityId", "timeUnixNano"],
            _ => &[],
        };
        [&of_all, own, of_scrape].concat()
    }

    const fn running_totals(self) -> &'static [RunningTotals] {
        match self {
            Self::Total | Self::Average | Self::Extreme => &[RunningTotals::Distributions],
            Self::Percentile => &[RunningTotals::WithoutQuantiles],
            Self::PercentileOfBuckets => &[
                RunningTotals::WithoutQuantiles,
                RunningTotals::BoundCounters,
            ],
        }
    }

    const fn reads_buckets(self) -> bool {
        !matches!(self, Self::Total | Self::Average)
    }
}

/// The points that repeat what those before them had.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunningTotals {
    /// Histograms, where they say so, and summaries: their count and their sum are totals since
    /// their start. One that names no start can be a cloud's, which counts a minute by itself.
    Distributions,
    /// Those that say no quantile. A summary's quantiles are of its last minutes, as its sender
    /// worked them out.
    WithoutQuantiles,
    /// The buckets of a Prometheus histogram, each a counter that names its bound.
    BoundCounters,
}

impl RunningTotals {
    fn condition(self) -> String {
        let distributions = |of_summary: &str| {
            format!(
                "(ifNull(aggregationTemporality, '') = 'Cumulative' \
                 AND {POINT_TYPE} IN ('Histogram', 'ExponentialHistogram') \
                 OR {POINT_TYPE} = 'Summary' AND {BEGAN} > 0{of_summary})"
            )
        };
        match self {
            Self::Distributions => distributions(""),
            Self::WithoutQuantiles => distributions(" AND empty(summaryQuantiles)"),
            Self::BoundCounters => format!(
                "({POINT_TYPE} NOT IN ('{}') AND ifNull(aggregationTemporality, '') != 'Delta' \
                 AND mapContains(attributes, 'le'))",
                DISTRIBUTION_POINT_TYPES.join("', '")
            ),
        }
    }

    /// What is kept of a point, in the order of the places above.
    fn point(self, figure: MeasuredFigure) -> String {
        if self == Self::BoundCounters {
            return "tuple(time, value)".to_string();
        }
        let buckets = if figure.reads_buckets() {
            ", bucketCounts, ifNull(scale, 0), ifNull(positiveOffset, 0), positiveBucketCounts, \
             ifNull(zeroCount, 0), ifNull(negativeOffset, 0), negativeBucketCounts"
        } else {
            ""
        };
        let extremes = if figure == MeasuredFigure::Extreme {
            ", min, max"
        } else {
            ""
        };
        format!("tuple(time, count, coalesce(sum, value){buckets}{extremes})")
    }
}

/// The points a read takes: a metric's, in the time that was asked for.
#[derive(Debug, Clone)]
pub struct MeasuredPoints {
    table: Statement,
    /// Whose points are read, and the time asked for: conditions, each after an ` AND `.
    asked: Statement,
    /// The same conditions, from [`RUNNING_TOTALS_LOOKBACK_MINUTES`] before that time.
    read: Statement,
    /// What else is asked of a point, which may take longer to read than when it was measured and
    /// of which kind it is.
    conditions: Statement,
    /// The condition on the time alone.
    is_asked: Statement,
    /// When the time asked for begins.
    from: DateTime<Utc>,
    /// Since when all points of a series are read; `None` for ever.
    read_since: Option<DateTime<Utc>>,
    /// Whether it is the same time of several days: what a series has more than on the day
    /// before was not measured in it.
    is_daily: bool,
}

impl MeasuredPoints {
    /// The points of `table` from `from` until before `to` that meet the conditions `whose` and
    /// `conditions`, each of which follows an ` AND `. Those of `whose` are asked first: the
    /// project, and what else is read as fast.
    pub fn between(
        table: Statement,
        whose: &Statement,
        conditions: Statement,
        from: DateTime<Utc>,
        to: DateTime<Utc>,
    ) -> Self {
        Self::of_each_day(table, whose, conditions, &[from], to - from)
    }

    /// The same of the time `lasting` from each of `starts`, which are whole days apart.
    pub fn of_each_day(
        table: Statement,
        whose: &Statement,
        conditions: Statement,
        starts: &[DateTime<Utc>],
        lasting: Duration,
    ) -> Self {
        let lookback = Duration::minutes(RUNNING_TOTALS_LOOKBACK_MINUTES);
        let in_windows = |before: Duration| {
            let windows: Vec<String> = starts
                .iter()
                .map(|start| {
                    let (from, to) = (moment(*start - before), moment(*start + lasting));
                    format!("(time >= {from} AND time < {to})")
                })
                .collect();
            match windows.is_empty() {
                true => " AND FALSE".to_string(),
                false => format!(" AND ({})", windows.join(" OR ")),
            }
        };
        let with = |time: &str| {
            let mut all = whose.clone();
            all.push_sql(time);
            all
        };
        let from = starts.iter().min().copied();
        let from = from.unwrap_or(DateTime::UNIX_EPOCH);
        Self {
            table,
            asked: with(&in_windows(Duration::zero())),
            read: with(&in_windows(lookback)),
            conditions,
            is_asked: Statement::from_sql(in_windows(Duration::zero())),
            from,
            read_since: Some(from - lookback),
            is_daily: starts.len() > 1,
        }
    }

    /// The points of `table` that a request of the API asks for.
    pub(super) fn of_request(
        table: Statement,
        req: &AggregateRequest,
        gen: &StatementGenerator<'_>,
    ) -> Result<Self, ClickHouseError> {
        let (slow, fast): (Map<String, Value>, Map<String, Value>) = req
            .query
            .clone()
            .into_iter()
            .partition(|(key, value)| gen.is_read_slowly(key, value));
        let mut conditions = gen.to_where_statement(&slow, None)?;
        conditions.push_sql(&gen.read_filter_sql(None));
        let asked = gen.to_where_statement(&fast, None)?;
        let Some(time) = fast.get("time") else {
            return Ok(Self {
                table,
                read: asked.clone(),
                asked,
                conditions,
                is_asked: Statement::new(),
                from: req.start_timestamp,
                read_since: None,
                is_daily: false,
            });
        };
        let of_time = Map::from_iter([("time".to_string(), time.clone())]);
        let is_asked = gen.to_where_statement(&of_time, None)?;
        // A time that names no beginning is read as it is asked for.
        let (read, read_since) = match beginning_earlier(time) {
            Some((earlier, since)) => {
                let mut query = fast.clone();
                query.insert("time".to_string(), earlier);
                (gen.to_where_statement(&query, None)?, since)
            }
            None => (asked.clone(), req.start_timestamp),
        };
        Ok(Self {
            table,
            asked,
            read,
            conditions,
            is_asked,
            from: req.start_timestamp,
            read_since: Some(read_since),
            is_daily: false,
        })
    }

    /// The day of a point, counted from the first: nothing is carried from one to the next.
    fn day(&self) -> String {
        match (self.is_daily, self.read_since) {
            (true, Some(since)) => format!(
                "intDiv(toUnixTimestamp64Nano(time) - {}, {DAY_NANOS})",
                nanos(since)
            ),
            _ => "0".to_string(),
        }
    }

    /// Whether a series began in the time read, of its first point there. One that has the time
    /// of its start is of a series whose start nobody knows (OpenTelemetry's data model): what it
    /// holds was measured at any time before.
    fn began_in_it(&self) -> String {
        let known = format!("__began > 0 AND __began < toUnixTimestamp64Nano(__first.{TIME})");
        match self.read_since {
            Some(since) if self.is_daily => {
                format!(
                    "{known} AND __began >= {} + __day * {DAY_NANOS}",
                    nanos(since)
                )
            }
            Some(since) => format!("{known} AND __began >= {}", nanos(since)),
            None => known,
        }
    }
}

/// How the time asked for is cut. A step holds what was measured in it, however many points a
/// series has there.
#[derive(Debug, Clone, Copy)]
pub enum MeasuredSteps<'a> {
    /// All of it is one step.
    Whole,
    /// The beginning of the step that a point is in, an expression of its `time`.
    From(&'a Statement),
    /// Each point by itself.
    Points,
}

/// The points of a metric as rows of its table, `(SELECT time, … UNION ALL SELECT …)`: with
/// `time`, the columns that `figure` is worked out from and those of `kept`, which are names of
/// columns.
///
/// A point that is not a running total is answered as it is. One that says nothing was measured,
/// as some senders do of a route nobody asked for, is only part of a sum or a number: it is no
/// measurement of 0. Of a running total each step has a row for each series, with what it has
/// more than at the point before the step, at the time of its first point there. The first point
/// of a series counts whole when the series began in the time read, and so does a count that
/// fell, where the series does not say when it began: it started again from zero. Of any other
/// series nobody knows what its first point measured.
///
/// The lowest and the highest value of a running total are those since its start too. Where a
/// step went below or above them they are its own; else they are the ends of the buckets that
/// grew.
pub fn measured_rows(
    points: &MeasuredPoints,
    steps: MeasuredSteps<'_>,
    figure: MeasuredFigure,
    kept: &[&str],
) -> Statement {
    let mut columns = vec!["time"];
    for column in kept.iter().copied().chain(figure.columns()) {
        if !columns.contains(&column) {
            columns.push(column);
        }
    }
    let running_totals = figure.running_totals();
    let conditions: Vec<String> = running_totals.iter().map(|kind| kind.condition()).collect();

    let mut rows = Statement::from_sql(format!("(SELECT {} FROM ", columns.join(", ")));
    rows.append(&points.table);
    rows.push_sql(" WHERE TRUE");
    rows.append(&points.asked);
    rows.push_sql(&format!(" AND NOT ({})", conditions.join(" OR ")));
    if figure != MeasuredFigure::Total {
        rows.push_sql(" AND ifNull(count, 1) != 0");
    }
    rows.append(&points.conditions);
    for kind in running_totals {
        let grown = GrownRows {
            points,
            steps,
            figure,
            kind: *kind,
            columns: &columns,
        };
        rows.push_sql(" UNION ALL ");
        rows.append(&grown.statement());
    }
    rows.push_sql(")");
    rows
}

/// The rows of one kind of running totals.
struct GrownRows<'a> {
    points: &'a MeasuredPoints,
    steps: MeasuredSteps<'a>,
    figure: MeasuredFigure,
    kind: RunningTotals,
    columns: &'a [&'a str],
}

impl GrownRows<'_> {
    fn statement(&self) -> Statement {
        // The runs of a step, each from its first point to its last: a series that names no start
        // began again where its count fell. A step before the time asked for only has a last one.
        let of_series: String = self
            .columns
            .iter()
            .filter(|column| self.is_read(column))
            .map(|column| format!("__of_{column}, "))
            .collect();
        let more = match (self.is_of_bounds(), self.reads_buckets()) {
            (true, _) => "__step_at, ",
            (_, true) => "__bounds, ",
            _ => "",
        };
        let runs = around(
            &format!(
                "SELECT __series, __day, __asked, __began, {of_series}{more}\
                 arrayJoin(if(empty(__points), [(__first_point, __last_point)], \
                    arrayMap(run -> (run[1], run[-1]), arraySplit(\
                        (point, before) -> point.{COUNT} < before.{COUNT}, \
                        arraySort(point -> point.{TIME}, __points) AS __sorted, \
                        arrayPushFront(arrayPopBack(__sorted), __sorted[1])\
                    ))\
                 )) AS __run, __run.1 AS __first, __run.2 AS __last FROM ("
            ),
            &self.points_of_steps(),
            ")",
        );
        // What each had at the run before, which the first run of a step also compares with.
        let beside = around(
            "SELECT *, lagInFrame(1, 1, 0) OVER runs AS __has_before, \
             lagInFrame(__last) OVER runs AS __before FROM (",
            &runs,
            &format!(
                ") WINDOW runs AS (PARTITION BY __series, __day ORDER BY __last.{TIME} ASC \
                 ROWS BETWEEN 1 PRECEDING AND CURRENT ROW)"
            ),
        );
        let based = around(
            &format!(
                "SELECT *, if(__has_before = 1, __began = 0 AND __first.{COUNT} < __before.{COUNT}, \
                 {}) AS __is_whole, if(__has_before = 1, __before, __first) AS __base FROM (",
                self.points.began_in_it()
            ),
            &beside,
            ") WHERE __asked = 1",
        );
        let mut grown = format!(
            "SELECT *, if(__is_whole, __last.{COUNT}, \
             greatest(__last.{COUNT} - __base.{COUNT}, 0)) AS __count"
        );
        if !self.is_of_bounds() {
            grown.push_str(&format!(
                ", multiIf(__is_whole, __last.{TOTAL}, __count = 0, 0, \
                 __last.{TOTAL} - __base.{TOTAL}) AS __total"
            ));
        }
        if self.figure == MeasuredFigure::Extreme {
            grown.push_str(&format!(", {} AS __spans", spans_that_grew()));
        }
        let grown = around(&format!("{grown} FROM ("), &based, ")");

        let answers: Vec<String> = self
            .columns
            .iter()
            .map(|column| format!("{} AS {column}", self.answer(column)))
            .collect();
        // Nobody knows what a single point measured that has none to compare with.
        let is_known =
            format!("(__has_before = 1 OR __is_whole OR __first.{TIME} < __last.{TIME})");
        let after = if self.is_of_bounds() {
            // A histogram needs each of its bounds, and a bound may have had several runs.
            format!(") WHERE {is_known} GROUP BY __series, __day, __step_at")
        } else if self.figure == MeasuredFigure::Total {
            format!(") WHERE {is_known}")
        } else {
            ") WHERE __count > 0".to_string()
        };
        around(
            &format!("SELECT {} FROM (", answers.join(", ")),
            &grown,
            &after,
        )
    }

    /// The first and the last point of each series in each step, and all of them of a series that
    /// does not say when it began.
    fn points_of_steps(&self) -> Statement {
        let bounds = if self.reads_buckets() {
            ", explicitBounds"
        } else {
            ""
        };
        let mut rows = Statement::from_sql(format!(
            "SELECT cityHash64(projectId, name, primaryEntityId, {POINT_TYPE}, \
             mapKeys(attributes), mapValues(attributes), {BEGAN}{bounds}) AS __series, \
             {} AS __day, toUInt8(TRUE",
            self.points.day()
        ));
        rows.append(&self.points.is_asked);
        rows.push_sql(") AS __asked, if(__asked = 1, ");
        let (step, step_at) = match self.steps {
            MeasuredSteps::Whole => {
                let from = nanos(self.points.from);
                (
                    Statement::from_sql("0"),
                    Statement::from_sql(format!("fromUnixTimestamp64Nano(toInt64({from}))")),
                )
            }
            MeasuredSteps::From(step) => (
                around("cityHash64(", step, ")"),
                around("any(toDateTime64(", step, ", 9))"),
            ),
            MeasuredSteps::Points => (
                Statement::from_sql("cityHash64(time)"),
                Statement::from_sql("min(time)"),
            ),
        };
        rows.append(&step);
        rows.push_sql(", 0) AS __step");
        if self.is_of_bounds() {
            rows.append(&around(", ", &step_at, " AS __step_at"));
        }

        let point = self.kind.point(self.figure);
        rows.push_sql(&format!(
            ", any({BEGAN}) AS __began, \
             argMin({point}, time) AS __first_point, argMax({point}, time) AS __last_point, \
             groupArrayIf({point}, {BEGAN} = 0 AND __asked = 1) AS __points"
        ));
        let mut keys = "__series, __day, __asked, __step".to_string();
        for column in self.columns {
            if !self.is_read(column) {
                continue;
            }
            let read = match *column {
                "retentionDate" => "max(retentionDate)".to_string(),
                column if OF_A_SERIES.contains(&column) => format!("any({column})"),
                column => {
                    keys.push_str(&format!(", __of_{column}"));
                    column.to_string()
                }
            };
            rows.push_sql(&format!(", {read} AS __of_{column}"));
        }
        if self.reads_buckets() {
            rows.push_sql(", any(explicitBounds) AS __bounds");
        }
        rows.push_sql(" FROM ");
        rows.append(&self.points.table);
        rows.push_sql(" WHERE TRUE");
        rows.append(&self.points.read);
        // A marker that a series ended holds nothing.
        let holds = if self.is_of_bounds() {
            "isNotNull(value)"
        } else {
            "isNotNull(count)"
        };
        rows.push_sql(&format!(" AND {} AND {holds}", self.kind.condition()));
        rows.append(&self.points.conditions);
        rows.push_sql(&format!(" GROUP BY {keys}"));
        rows
    }

    fn is_of_bounds(&self) -> bool {
        self.kind == RunningTotals::BoundCounters
    }

    fn reads_buckets(&self) -> bool {
        !self.is_of_bounds() && self.figure.reads_buckets()
    }

    /// Whether `column` is read of the points, not worked out.
    fn is_read(&self, column: &str) -> bool {
        const WORKED_OUT: [&str; 17] = [
            "time",
            "timeUnixNano",
            "value",
            "sum",
            "count",
            "min",
            "max",
            "bucketCounts",
            "explicitBounds",
            "scale",
            "positiveOffset",
            "positiveBucketCounts",
            "zeroCount",
            "negativeOffset",
            "negativeBucketCounts",
            "summaryQuantiles",
            "summaryValues",
        ];
        !WORKED_OUT.contains(&column)
    }

    /// What a row answers as `column`.
    fn answer(&self, column: &str) -> String {
        let of_bound = self.is_of_bounds();
        // All bounds of a histogram have the time of their step, whichever of them grew first.
        let at = if of_bound {
            "__step_at".to_string()
        } else {
            format!("__first.{TIME}")
        };
        match column {
            "time" => at,
            "timeUnixNano" => format!("toUInt64(toUnixTimestamp64Nano({at}))"),
            "value" if of_bound => "sum(__count)".to_string(),
            "value" => "__total".to_string(),
            "sum" if !of_bound => "__total".to_string(),
            "count" if !of_bound => "__count".to_string(),
            "min" if !of_bound => lowest_of_step(),
            "max" if !of_bound => highest_of_step(),
            "bucketCounts" if self.reads_buckets() => grown_buckets(),
            "explicitBounds" if self.reads_buckets() => "__bounds".to_string(),
            "scale" if self.reads_buckets() => format!("__last.{SCALE}"),
            "positiveOffset" if self.reads_buckets() => format!("__last.{OFFSET}"),
            "positiveBucketCounts" if self.reads_buckets() => grown_powers(POSITIVE, OFFSET),
            "zeroCount" if self.reads_buckets() => grown_zeros(),
            "negativeOffset" if self.reads_buckets() => format!("__last.{NEGATIVE_OFFSET}"),
            "negativeBucketCounts" if self.reads_buckets() => {
                grown_powers(NEGATIVE, NEGATIVE_OFFSET)
            }
            "sum" | "min" | "max" => "CAST(NULL, 'Nullable(Float64)')".to_string(),
            "count" | "zeroCount" => "CAST(NULL, 'Nullable(Int64)')".to_string(),
            "scale" | "positiveOffset" | "negativeOffset" => {
                "CAST(0, 'Nullable(Int32)')".to_string()
            }
            "bucketCounts" | "positiveBucketCounts" | "negativeBucketCounts" => {
                "CAST([], 'Array(Int64)')".to_string()
            }
            "explicitBounds" | "summaryQuantiles" | "summaryValues" => {
                "CAST([], 'Array(Float64)')".to_string()
            }
            column if of_bound => format!("any(__of_{column})"),
            column => format!("__of_{column}"),
        }
    }
}

/// What each count of the array at `place` has more than before.
fn more_than_before(place: u8) -> String {
    format!(
        "arrayMap((counted, before) -> greatest(counted - before, 0), __last.{place}, \
         arrayResize(__base.{place}, length(__last.{place}), 0))"
    )
}

/// What the buckets between given bounds grew by.
fn grown_buckets() -> String {
    format!(
        "if(__is_whole, __last.{BUCKETS}, {})",
        more_than_before(BUCKETS)
    )
}

/// What the bucket of an exponential histogram's zeros grew by.
fn grown_zeros() -> String {
    format!("if(__is_whole, __last.{ZEROS}, greatest(__last.{ZEROS} - __base.{ZEROS}, 0))")
}

/// What the buckets of an exponential histogram grew by, on the side at `place`, the first of
/// which has the number at `offset`. A series only ever makes its buckets wider, when its values
/// lie too far apart: 2^k of those before are then one of now.
fn grown_powers(place: u8, offset: u8) -> String {
    let first = "bitShiftLeft(first_power + i - 1, narrower) - first_before + 1";
    let last = format!("{first} + bitShiftLeft(toInt64(1), narrower) - 1");
    // Of those before, the first that is in each of now, and how many are.
    let before = with(
        &[
            ("first_power", format!("toInt64(__last.{offset})")),
            ("narrower", format!("__base.{SCALE} - __last.{SCALE}")),
            ("first_before", format!("__base.{offset}")),
            ("number_before", format!("toInt64(length(__base.{place}))")),
            ("places", format!("arrayEnumerate(__last.{place})")),
        ],
        &format!(
            "arrayMap(i -> (greatest({first}, 1), toUInt64(greatest(\
                least({last}, number_before) - greatest({first}, 1) + 1, 0\
             ))), places)"
        ),
    );
    format!(
        "multiIf(__is_whole OR empty(__base.{place}), __last.{place}, \
         __base.{SCALE} = __last.{SCALE} AND __base.{offset} = __last.{offset}, {}, \
         __base.{SCALE} < __last.{SCALE}, [], \
         arrayMap((counted, before) -> greatest(counted - before, 0), __last.{place}, \
            arrayReduceInRanges('sum', {before}, __base.{place})))",
        more_than_before(place)
    )
}

/// `expression` with each of `values` under its name.
///
/// What a lambda takes from outside, ClickHouse before 26.8 copies for each element it goes
/// through, and a point with all its buckets where it takes one figure of it: thousands of buckets
/// thousands of times. So no lambda here takes more than numbers, and the lists it goes through.
fn with(values: &[(&str, String)], expression: &str) -> String {
    let (names, values): (Vec<&str>, Vec<String>) = values
        .iter()
        .map(|(name, value)| (*name, format!("[{value}]")))
        .unzip();
    format!(
        "arrayMap(({}) -> {expression}, {})[1]",
        names.join(", "),
        values.join(", ")
    )
}

/// The buckets that grew, each as its lower end, its upper end and by how much.
fn spans_that_grew() -> String {
    let powers = |place: u8, offset: u8, lower: &str, upper: &str| {
        with(
            &[
                (
                    "base",
                    format!("pow(2.0, pow(2.0, -toFloat64(__last.{SCALE})))"),
                ),
                ("first_power", format!("toFloat64(__last.{offset})")),
                ("counts", grown_powers(place, offset)),
            ],
            &format!(
                "arrayMap((grown, i) -> ({lower}, {upper}, grown), counts, arrayEnumerate(counts))"
            ),
        )
    };
    let start = "pow(base, first_power + toFloat64(i) - 1)";
    let end = "pow(base, first_power + toFloat64(i))";
    format!(
        "arrayFilter(span -> span.3 > 0 AND NOT isNaN(span.1), arrayConcat(\
            if(empty(__bounds), [], arrayZip(\
                arrayResize(arrayPushFront(__bounds, least(__bounds[1], 0)), \
                    length(__last.{BUCKETS})), \
                arrayResize(__bounds, length(__last.{BUCKETS}), \
                    ifNull(__last.{HIGHEST}, __bounds[-1] * 1.5)), \
                {}\
            )), \
            {}, \
            [(0., 0., {})], \
            {}\
        ))",
        grown_buckets(),
        powers(POSITIVE, OFFSET, start, end),
        grown_zeros(),
        powers(
            NEGATIVE,
            NEGATIVE_OFFSET,
            &format!("-{end}"),
            &format!("-{start}")
        ),
    )
}

/// Whether the end recorded at `place` is one of the step: it `passes` the one before, or there
/// was nothing before.
fn is_of_the_step(place: u8, passes: &str) -> String {
    format!(
        "isNotNull(__last.{place}) \
         AND (__is_whole OR ifNull(__last.{place} {passes} __base.{place}, 1))"
    )
}

fn lowest_of_step() -> String {
    format!(
        "multiIf({}, __last.{LOWEST}, empty(__spans), NULL, \
         greatest(arrayMin(span -> span.1, __spans), ifNull(__last.{LOWEST}, -inf)))",
        is_of_the_step(LOWEST, "<")
    )
}

fn highest_of_step() -> String {
    format!(
        "multiIf({}, __last.{HIGHEST}, empty(__spans), NULL, \
         least(arrayMax(span -> span.2, __spans), ifNull(__last.{HIGHEST}, inf)))",
        is_of_the_step(HIGHEST, ">")
    )
}

/// `statement` between `before` and `after`.
fn around(before: &str, statement: &Statement, after: &str) -> Statement {
    let mut all = Statement::from_sql(before);
    all.append(statement);
    all.push_sql(after);
    all
}

/// A moment as ClickHouse compares it with the time of a point.
fn moment(at: DateTime<Utc>) -> String {
    format!(
        "toDateTime64('{}', 9, 'UTC')",
        format_clickhouse_datetime64(at)
    )
}

fn nanos(at: DateTime<Utc>) -> i64 {
    at.timestamp_nanos_opt().unwrap_or(0)
}

/// A filter on `time`, beginning [`RUNNING_TOTALS_LOOKBACK_MINUTES`] earlier, and when it begins
/// then; `None` for one that names no beginning.
fn beginning_earlier(filter: &Value) -> Option<(Value, DateTime<Utc>)> {
    let mut earlier = filter.as_object()?.clone();
    let names_it = match earlier.get("_type")?.as_str()? {
        "InBetween" => "startValue",
        "GreaterThan" | "GreaterThanOrEqual" => "value",
        _ => return None,
    };
    let start = parse_datetime_value(earlier.get(names_it)?).ok()?;
    let since = start - Duration::minutes(RUNNING_TOTALS_LOOKBACK_MINUTES);
    let moment = json!({ "_type": "DateTime", "value": since.to_rfc3339() });
    earlier.insert(names_it.to_string(), moment);
    Some((Value::Object(earlier), since))
}
