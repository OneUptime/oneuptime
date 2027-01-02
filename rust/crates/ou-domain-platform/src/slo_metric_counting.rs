//! A Metric SLO's good and total events, from its services' metric (#8445), as Node's
//! `SloMetricCounting` counts them.
//!
//! The metric's points are read into series - a service, a full attribute set, a temporality
//! and a start time - and each series is turned into what it added in each 5-minute step, the
//! way Prometheus' `increase()` reads a counter:
//!
//! - a CUMULATIVE series' points are running totals: each point adds what it grew by since the
//!   one before it, and a point lower than the one before it is a restart from zero, so all of
//!   it is new. Its first point counts from zero only when its series started in the read
//!   range; otherwise it is the baseline the next point grows from.
//! - a DELTA series' points are each what was added since the export before, so each point
//!   adds itself.
//!
//! A point's growth counts in the step its time falls in. The points are read from
//! [`SLO_METRIC_LOOKBACK_MINUTES`] before the range, only so the range's first points have a
//! baseline: what they added is all that is counted.
//!
//! Each point is a triple - its time, its total and its good part - so the two kinds share the
//! counting: a counter's (an OpenTelemetry Sum's) total is its value, and its good part its
//! value on a series its good condition matches; a histogram's total is its count of
//! observations, and its good part the counts of its buckets whose upper bound is at or under
//! the value (the last bucket, which has none, never is).
//!
//! Only the SLO's services' points are read, and only of the metric's own type: a gauge, a
//! summary or an exponential histogram of the same name counts nothing - and an SLO that
//! counted nothing says why when its metric's newest point is of another kind
//! ([`slo_metric_uncounted_reason`]).

use crate::slo::{SLO_METRIC_FILTER_MAX_LENGTH, SLO_METRIC_FILTER_MAX_TERMS};
use crate::slo_request_filter::{
    parse_search_query, predicate_to_wire_value, SearchTokenType, SearchValuePredicate,
};
use crate::state::{SloMetricKind, SloMetricQueryConfig};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, wire_value_to_f64, ChParamType, ClickHouseClient,
    ClickHouseError, QuerySettings, Statement, StatementGenerator, TimeoutOverflowMode,
    METRIC_ROW_HAS_RECORDED_VALUE_SQL,
};
use ou_model_hooks::js;
use ou_model_hooks::metric_name::stored_metric_name;
use ou_schema_ir::find_ch_table;
use serde_json::{Map, Value};

/// How far before a range its points are read, as baselines (`SLO_METRIC_LOOKBACK_MINUTES`).
pub const SLO_METRIC_LOOKBACK_MINUTES: i64 = 30;

/// How long one count of a metric's points may run (`SLO_METRIC_COUNT_TIME_LIMIT_SECONDS`).
pub const SLO_METRIC_COUNT_TIME_LIMIT_SECONDS: u32 = 45;

/// A bucket's upper bound read as at or under the value when within this share of it:
/// 0.3 stored and read back as 0.30000000000000004 is 0.3 (`BOUND_TOLERANCE`).
const BOUND_TOLERANCE: f64 = 1e-9;

/// What an SLO whose metric is a gauge waits for (`SLO_METRIC_GAUGE_REASON`).
pub const SLO_METRIC_GAUGE_REASON: &str = "This SLO's metric is a gauge, which has no events to count: a Metric SLO counts a counter's or a histogram's events, and every cloud metric OneUptime reads is a gauge. Measure it by a metric monitor's uptime instead, or choose a counter or a histogram its services send.";

/// What an SLO whose metric is of no kind it counts waits for
/// (`SLO_METRIC_UNCOUNTABLE_REASON`).
pub const SLO_METRIC_UNCOUNTABLE_REASON: &str = "This SLO's metric is neither a counter nor an explicit-bucket histogram, so it has no events to count. Choose a counter or a histogram its services send.";

/// What an SLO counting a histogram as a counter waits for
/// (`SLO_METRIC_HISTOGRAM_AS_COUNTER_REASON`).
pub const SLO_METRIC_HISTOGRAM_AS_COUNTER_REASON: &str = "This SLO counts its metric as a counter, and its metric is a histogram. Choose \"A histogram, by a value\" under Good Events in its Settings.";

/// What an SLO counting a counter as a histogram waits for
/// (`SLO_METRIC_COUNTER_AS_HISTOGRAM_REASON`).
pub const SLO_METRIC_COUNTER_AS_HISTOGRAM_REASON: &str = "This SLO counts its metric as a histogram, and its metric is a counter. Choose \"A counter, by a condition\" under Good Events in its Settings.";

/// One term of a metric search: always an attribute (`SloMetricAttributeTerm`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SloMetricAttributeTerm {
    /// The attribute's key.
    pub key: String,
    /// What it matches, already negated for a leading `-`.
    pub predicate: SearchValuePredicate,
}

/// Why a metric search cannot be read (`SLO_METRIC_QUERY_ERRORS`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SloMetricSearchProblem {
    /// Longer than [`SLO_METRIC_FILTER_MAX_LENGTH`], in UTF-16 units as Node measures it.
    TooLong,
    /// More terms than [`SLO_METRIC_FILTER_MAX_TERMS`].
    TooManyTerms,
    /// Free text: the token as typed.
    FreeText(String),
}

impl SloMetricSearchProblem {
    /// What is wrong, in English.
    pub fn message(&self) -> String {
        match self {
            Self::TooLong => format!(
                "A metric search can be at most {SLO_METRIC_FILTER_MAX_LENGTH} characters long."
            ),
            Self::TooManyTerms => {
                format!("A metric search can have at most {SLO_METRIC_FILTER_MAX_TERMS} terms.")
            }
            Self::FreeText(text) => format!(
                "A metric search takes the metric's attributes, such as @http.route:/checkout* or @http.response.status_code:<500. \"{text}\" is not one."
            ),
        }
    }
}

/// A metric search - the good condition or the filter - read into its terms
/// (`parseSloMetricSearch`). Every term is an attribute: `@k:v`, or `k:v`, which the grammar
/// reads as an attribute here since a metric search knows no fields. Free text has nothing to
/// match on a metric, so it is refused with what to write.
pub fn parse_slo_metric_search(
    raw: Option<&str>,
) -> Result<Vec<SloMetricAttributeTerm>, SloMetricSearchProblem> {
    let Some(search) = raw.map(js::trim).filter(|search| !search.is_empty()) else {
        return Ok(Vec::new());
    };
    if js::length(search) > SLO_METRIC_FILTER_MAX_LENGTH {
        return Err(SloMetricSearchProblem::TooLong);
    }
    let tokens = parse_search_query(search, &[]);
    if tokens.len() > SLO_METRIC_FILTER_MAX_TERMS {
        return Err(SloMetricSearchProblem::TooManyTerms);
    }
    let mut terms = Vec::with_capacity(tokens.len());
    for token in tokens {
        if token.token_type == SearchTokenType::FreeText {
            return Err(SloMetricSearchProblem::FreeText(token.raw));
        }
        terms.push(SloMetricAttributeTerm {
            key: token.key,
            predicate: token.predicate,
        });
    }
    Ok(terms)
}

/// The metric table's statement generator.
fn metric_generator(database: &str) -> Result<StatementGenerator<'static>, String> {
    let table = find_ch_table("MetricItemV3").ok_or("The MetricItemV3 table is not known.")?;
    Ok(StatementGenerator::new(table, database))
}

/// Each term as the `AND ...` fragment of the metric table's statement generator
/// (`toTermStatement`), so each value is a typed parameter.
fn push_terms(
    statement: &mut Statement,
    generator: &StatementGenerator<'_>,
    terms: &[SloMetricAttributeTerm],
) -> Result<(), ClickHouseError> {
    for term in terms {
        let mut attributes = Map::new();
        attributes.insert(term.key.clone(), predicate_to_wire_value(&term.predicate));
        let mut query = Map::new();
        query.insert("attributes".to_string(), Value::Object(attributes));
        statement.append(&generator.to_where_statement(&query, None)?);
    }
    Ok(())
}

/// The terms of a search a stored configuration holds, or why it cannot be counted.
fn countable_terms(raw: Option<&str>) -> Result<Vec<SloMetricAttributeTerm>, String> {
    parse_slo_metric_search(raw).map_err(|problem| problem.message())
}

/// Resource attribute key identifying a release's canary version (`SLO_RELEASE_CHECK_VERSION_ATTRIBUTE`).
pub const SLO_RELEASE_CHECK_VERSION_ATTRIBUTE: &str = "resource.service.version";

/// Input for [`increases_statement`] (avoids `too_many_arguments`).
struct MetricIncreasesInput<'a> {
    database: &'a str,
    project_id: &'a str,
    service_ids: &'a [String],
    config: &'a SloMetricQueryConfig,
    range: (DateTime<Utc>, DateTime<Utc>),
    service_version: Option<&'a str>,
}

/// Every point's growth in `[from, to)` as `increase`, a tuple of its time, its total and its
/// good part, one row each (`buildIncreasesStatement`): the SELECT the counts are summed from.
fn increases_statement(
    generator: &StatementGenerator<'_>,
    input: &MetricIncreasesInput<'_>,
) -> Result<Statement, String> {
    let &MetricIncreasesInput {
        database,
        project_id,
        service_ids,
        config,
        range: (from, to),
        service_version,
    } = input;
    let read_from = from - Duration::minutes(SLO_METRIC_LOOKBACK_MINUTES);
    let filter_terms = countable_terms(config.filter.as_deref())?;
    let compile =
        |err: ClickHouseError| format!("The metric's search could not be compiled: {err}");

    // The growth of each series: a cumulative series' steps between its points (and its first
    // point when it started in the read range), or a delta series' points themselves. A series
    // that starts at its first point has been counting for nobody knows how long: whoever sent it
    // saw it then for the first time.
    let mut stmt = Statement::from_sql(
        "SELECT arrayJoin(if(isCumulative, arrayConcat(arraySlice([seriesPoints[1]], 1, startedInRead), \
         arrayMap((current, previous) -> if(current.2 >= previous.2, \
         (current.1, current.2 - previous.2, greatest(current.3 - previous.3, 0)), \
         (current.1, greatest(current.2, 0), greatest(current.3, 0))), \
         arrayPopFront(seriesPoints), arrayPopBack(seriesPoints))), seriesPoints)) AS increase FROM (",
    );
    // Each series' points in time order, as (time, total, good part).
    stmt.push_sql("SELECT arraySort(groupArray((time, ");
    match config.kind {
        SloMetricKind::Counter => {
            let good_terms = countable_terms(config.good_filter.as_deref())?;
            stmt.push_sql("toFloat64(ifNull(value, 0)), if((1 = 1");
            push_terms(&mut stmt, generator, &good_terms).map_err(compile)?;
            stmt.push_sql("), toFloat64(ifNull(value, 0)), 0)");
        }
        SloMetricKind::Histogram => {
            let bound = config
                .good_at_or_under
                .filter(|bound| bound.is_finite())
                .ok_or(
                    "This SLO's histogram has no value its good observations stay at or under.",
                )?
                * (1.0 + BOUND_TOLERANCE);
            // Each bucket comes with its bound, the last one with none. ClickHouse before 26.8
            // copies what a lambda takes from outside for each element, so it takes no list.
            stmt.push_sql(
                "toFloat64(ifNull(count, 0)), arraySum(arrayMap((counted, bucketBound) -> \
                 if(bucketBound <= ",
            );
            stmt.push_param(ChParamType::Double, format!("{bound:?}"));
            stmt.push_sql(
                ", toFloat64(counted), 0), bucketCounts, \
                 arrayResize(explicitBounds, length(bucketCounts), inf)))",
            );
        }
    }
    stmt.push_sql(
        "))) AS seriesPoints, ifNull(aggregationTemporality, '') = 'Cumulative' AS isCumulative, \
         toUInt8(ifNull(min(startTime) >= ",
    );
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read_from),
    );
    stmt.push_sql(" AND min(startTime) < min(time), 0)) AS startedInRead FROM ");
    stmt.push_identifier(database);
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND name = ");
    stmt.push_param(ChParamType::String, stored_metric_name(&config.metric_name));
    stmt.push_sql(" AND primaryEntityId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(service_ids));
    stmt.push_sql(" AND time >= ");
    stmt.push_param(
        ChParamType::DateTime64,
        format_clickhouse_datetime64(read_from),
    );
    stmt.push_sql(" AND time < ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to));
    stmt.push_sql(" AND retentionDate >= now() AND metricPointType = ");
    stmt.push_param(
        ChParamType::String,
        match config.kind {
            SloMetricKind::Counter => "Sum",
            SloMetricKind::Histogram => "Histogram",
        }
        .to_string(),
    );
    // A stale marker ends its series and holds no count: read as 0 it was a counter reset,
    // and the series' next point counted its whole total again.
    stmt.push_sql(" AND ");
    stmt.push_sql(METRIC_ROW_HAS_RECORDED_VALUE_SQL);
    push_terms(&mut stmt, generator, &filter_terms).map_err(compile)?;
    if let Some(version) = service_version.map(str::trim).filter(|v| !v.is_empty()) {
        stmt.push_sql(" AND attributes[");
        stmt.push_param(
            ChParamType::String,
            SLO_RELEASE_CHECK_VERSION_ATTRIBUTE.to_string(),
        );
        stmt.push_sql("] = ");
        stmt.push_param(ChParamType::String, version.to_string());
    }
    // One group per series: its service, its attribute set, its temporality and its start
    // time, which a restart that says so (a new start time) changes.
    stmt.push_sql(
        " GROUP BY primaryEntityId, aggregationTemporality, \
         cityHash64(mapKeys(attributes), mapValues(attributes)), ifNull(startTimeUnixNano, 0))",
    );
    Ok(stmt)
}

/// A count ClickHouse answered, which may arrive as text; anything else is none (`toCount`).
fn to_count(value: Option<&Value>) -> f64 {
    let count = value
        .and_then(|value| wire_value_to_f64(value, "count").ok())
        .unwrap_or(0.0);
    if count.is_finite() && count > 0.0 {
        count
    } else {
        0.0
    }
}

/// The good and total events of every step of `range` that has any (`countRange`'s query,
/// `buildCountStatement`): each step's start, in seconds, with its good and total events,
/// never more good than total (`toCounts`). A step without events is not in the answer.
pub async fn count_metric_steps(
    ch: &ClickHouseClient,
    project_id: &str,
    service_ids: &[String],
    config: &SloMetricQueryConfig,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    step_seconds: i64,
) -> Result<Vec<(i64, f64, f64)>, String> {
    if service_ids.is_empty() || from >= to {
        return Ok(Vec::new());
    }
    let generator = metric_generator(ch.database())?;
    let mut stmt = Statement::from_sql(format!(
        "SELECT intDiv(toUnixTimestamp(increase.1), {step_seconds}) * {step_seconds} AS stepStart, \
         sum(greatest(increase.2, 0)) AS totalCount, sum(greatest(increase.3, 0)) AS goodCount FROM ("
    ));
    stmt.append(&increases_statement(
        &generator,
        &MetricIncreasesInput {
            database: ch.database(),
            project_id,
            service_ids,
            config,
            range: (from, to),
            service_version: None,
        },
    )?);
    stmt.push_sql(") WHERE increase.1 >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(from));
    stmt.push_sql(" AND increase.1 < ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to));
    stmt.push_sql(" GROUP BY stepStart");
    let settings = QuerySettings {
        max_execution_time_secs: Some(SLO_METRIC_COUNT_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    };
    let rows = ch
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| format!("Failed to count the metric's events: {err}"))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let step = to_count(row.get("stepStart"));
            let total = to_count(row.get("totalCount"));
            let good = to_count(row.get("goodCount")).min(total);
            (step > 0.0).then_some((step as i64, good, total))
        })
        .collect())
}

/// Counts `(good, total)` metric events in `[from, to)` for a live SLO release check
/// (`SloMetricCounting.countRecent`), optionally filtered to one `resource.service.version`.
pub async fn count_recent_metric_events(
    ch: &ClickHouseClient,
    project_id: &str,
    service_ids: &[String],
    config: &SloMetricQueryConfig,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
    service_version: Option<&str>,
) -> Result<(u64, u64), String> {
    if service_ids.is_empty() || from >= to {
        return Ok((0, 0));
    }
    let generator = metric_generator(ch.database())?;
    let mut stmt = Statement::from_sql(
        "SELECT sum(greatest(increase.2, 0)) AS totalCount, \
         sum(greatest(increase.3, 0)) AS goodCount FROM (",
    );
    stmt.append(&increases_statement(
        &generator,
        &MetricIncreasesInput {
            database: ch.database(),
            project_id,
            service_ids,
            config,
            range: (from, to),
            service_version,
        },
    )?);
    stmt.push_sql(") WHERE increase.1 >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(from));
    stmt.push_sql(" AND increase.1 < ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to));
    let settings = QuerySettings {
        max_execution_time_secs: Some(SLO_METRIC_COUNT_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        bound_scan_memory: true,
        ..QuerySettings::default()
    };
    let rows = ch
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| format!("Failed to count the metric's events: {err}"))?;
    let Some(row) = rows.first() else {
        return Ok((0, 0));
    };
    let total = to_count(row.get("totalCount")).round() as u64;
    let good = (to_count(row.get("goodCount")).round() as u64).min(total);
    Ok((good, total))
}

/// The kind of point (`Sum`, `Histogram`, `Gauge`...) the metric's newest point of the SLO's
/// services is, in `[from, to)` (`getNewestPointType`): what an SLO that counted nothing says
/// it waits for. Any kind, so the newest of whichever was sent; `None` when there is none.
pub async fn newest_metric_point_type(
    ch: &ClickHouseClient,
    project_id: &str,
    service_ids: &[String],
    metric_name: &str,
    (from, to): (DateTime<Utc>, DateTime<Utc>),
) -> Result<Option<String>, String> {
    let metric_name = stored_metric_name(metric_name);
    if service_ids.is_empty() || metric_name.is_empty() {
        return Ok(None);
    }
    let mut stmt = Statement::from_sql("SELECT metricPointType FROM ");
    stmt.push_identifier(ch.database());
    stmt.push_sql(".MetricItemV3 WHERE projectId = ");
    stmt.push_param(ChParamType::String, project_id.to_string());
    stmt.push_sql(" AND name = ");
    stmt.push_param(ChParamType::String, metric_name);
    stmt.push_sql(" AND primaryEntityId IN ");
    stmt.push_param(ChParamType::ArrayString, to_array_text(service_ids));
    stmt.push_sql(" AND time >= ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(from));
    stmt.push_sql(" AND time < ");
    stmt.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(to));
    stmt.push_sql(" AND retentionDate >= now() ORDER BY time DESC LIMIT 1");
    let settings = QuerySettings {
        max_execution_time_secs: Some(SLO_METRIC_COUNT_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let rows = ch
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(|err| format!("Failed to read the metric's newest point: {err}"))?;
    Ok(rows
        .first()
        .and_then(|row| row.get("metricPointType"))
        .and_then(Value::as_str)
        .filter(|point_type| !point_type.is_empty())
        .map(str::to_string))
}

/// Why a Metric SLO that counted nothing counted nothing, from the kind of its metric's newest
/// point (`getSloMetricUncountedReason`): `None` when that point is of the kind it counts, or
/// there is none.
pub fn slo_metric_uncounted_reason(
    metric_point_type: Option<&str>,
    kind: Option<SloMetricKind>,
) -> Option<&'static str> {
    match metric_point_type {
        None | Some("") => None,
        Some("Sum") => (kind == Some(SloMetricKind::Histogram))
            .then_some(SLO_METRIC_COUNTER_AS_HISTOGRAM_REASON),
        Some("Histogram") => {
            (kind == Some(SloMetricKind::Counter)).then_some(SLO_METRIC_HISTOGRAM_AS_COUNTER_REASON)
        }
        Some("Gauge") => Some(SLO_METRIC_GAUGE_REASON),
        Some(_) => Some(SLO_METRIC_UNCOUNTABLE_REASON),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slo_request_filter::SearchValueOperator as Op;
    use ou_db_ch::testing::fresh_clickhouse_tables;
    use ou_db_ch::SettingValue;

    #[test]
    fn a_metric_search_reads_every_term_as_an_attribute() -> Result<(), SloMetricSearchProblem> {
        let terms = parse_slo_metric_search(Some(
            " @http.response.status_code:<500 http.route:/checkout* -@k:\"a b\" ",
        ))?;
        let keys: Vec<(&str, Op)> = terms
            .iter()
            .map(|term| (term.key.as_str(), term.predicate.operator))
            .collect();
        assert_eq!(
            keys,
            vec![
                ("http.response.status_code", Op::LessThan),
                ("http.route", Op::Wildcard),
                ("k", Op::NotEquals),
            ]
        );
        assert_eq!(terms[2].predicate.value, "a b");
        assert!(parse_slo_metric_search(Some("   "))?.is_empty());
        assert!(parse_slo_metric_search(None)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_metric_search_refuses_free_text_and_too_much() {
        let free = parse_slo_metric_search(Some("@k:v checkout"));
        assert_eq!(
            free.as_ref().map_err(SloMetricSearchProblem::message),
            Err("A metric search takes the metric's attributes, such as @http.route:/checkout* or @http.response.status_code:<500. \"checkout\" is not one.".to_string())
        );
        let many = (0..11)
            .map(|i| format!("@k{i}:v"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            parse_slo_metric_search(Some(&many)),
            Err(SloMetricSearchProblem::TooManyTerms)
        );
        assert_eq!(
            parse_slo_metric_search(Some(&format!("@k:{}", "v".repeat(500)))),
            Err(SloMetricSearchProblem::TooLong)
        );
    }

    #[test]
    fn an_uncounted_metric_says_what_it_is() {
        use SloMetricKind::{Counter, Histogram};
        assert_eq!(slo_metric_uncounted_reason(None, Some(Counter)), None);
        assert_eq!(slo_metric_uncounted_reason(Some(""), Some(Counter)), None);
        assert_eq!(
            slo_metric_uncounted_reason(Some("Sum"), Some(Counter)),
            None
        );
        assert_eq!(
            slo_metric_uncounted_reason(Some("Sum"), Some(Histogram)),
            Some(SLO_METRIC_COUNTER_AS_HISTOGRAM_REASON)
        );
        assert_eq!(
            slo_metric_uncounted_reason(Some("Histogram"), Some(Counter)),
            Some(SLO_METRIC_HISTOGRAM_AS_COUNTER_REASON)
        );
        assert_eq!(
            slo_metric_uncounted_reason(Some("Histogram"), Some(Histogram)),
            None
        );
        assert_eq!(
            slo_metric_uncounted_reason(Some("Gauge"), Some(Histogram)),
            Some(SLO_METRIC_GAUGE_REASON)
        );
        assert_eq!(
            slo_metric_uncounted_reason(Some("ExponentialHistogram"), None),
            Some(SLO_METRIC_UNCOUNTABLE_REASON)
        );
    }

    /// A histogram may be sent with thousands of buckets. ClickHouse before 26.8 copies a list that
    /// a lambda takes from outside once for each element it goes through: of as many bounds, that
    /// is the square of their number.
    #[tokio::test]
    async fn a_histogram_of_many_buckets_is_counted_in_memory_in_line_with_their_number(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, ch) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
        let point = |temporality: &str, minutes_ago: i64, counts: &str, bounds: &str| {
            format!(
                "SELECT 'p-1', 's-1', 'sizes', 'Histogram', '{temporality}', \
                 now() - INTERVAL {minutes_ago} MINUTE, {counts} AS counts, arraySum(counts), \
                 {bounds}, now() + INTERVAL 1 DAY"
            )
        };
        let limits = "arrayMap(place -> toFloat64(place), range(1, 4000))";
        let points = [
            // Each of four thousand buckets grew from 1 to 3.
            point("Cumulative", 20, "arrayWithConstant(4000, 1)", limits),
            point("Cumulative", 5, "arrayWithConstant(4000, 3)", limits),
            // The last bucket has no bound, and is the only one of a histogram without any.
            point("Delta", 5, "[1, 20, 300]", "[1000, 1001]"),
            point("Delta", 5, "[4000]", "[]"),
        ];
        ch.execute(&format!(
            "INSERT INTO MetricItemV3 (projectId, primaryEntityId, name, metricPointType, \
             aggregationTemporality, time, bucketCounts, count, explicitBounds, retentionDate) {}",
            points.join(" UNION ALL ")
        ))
        .await?;

        let config = SloMetricQueryConfig {
            metric_name: "sizes".to_string(),
            kind: SloMetricKind::Histogram,
            good_filter: None,
            good_at_or_under: Some(1_000.0),
            filter: None,
        };
        let to = Utc::now();
        let increases = increases_statement(
            &metric_generator(ch.database())?,
            &MetricIncreasesInput {
                database: ch.database(),
                project_id: "p-1",
                service_ids: &["s-1".to_string()],
                config: &config,
                range: (to - Duration::minutes(10), to),
                service_version: None,
            },
        )?;
        let mut counts =
            Statement::from_sql("SELECT sum(increase.2) AS total, sum(increase.3) AS good FROM (");
        counts.append(&increases);
        counts.push_sql(")");
        let little_memory = QuerySettings {
            max_memory_usage_bytes: 128 * 1024 * 1024,
            ..QuerySettings::default()
        };
        let settings =
            little_memory.with_additional("enable_lazy_columns_replication", SettingValue::Int(0));
        let rows = ch.query_statement_json_values(&counts, &settings).await?;
        let counted = |name: &str| rows.first().map(|row| to_count(row.get(name)));
        assert_eq!(counted("total"), Some(8_000.0 + 321.0 + 4_000.0));
        assert_eq!(counted("good"), Some(2_000.0 + 1.0));
        Ok(())
    }
}
