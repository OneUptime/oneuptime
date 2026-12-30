//! What an SLO's monthly report is read from: whether the SLO, as it is set up now, has
//! anything to report (`SloMonthlyReportMeasurement.measure`), and the counted requests or
//! events of each month (`SloRequestCounting.readRangeSums`).

use super::setup::{unmeasurable, SloSetup, Span, Unmeasurable};
use super::{analytics_away, compute_event_sli, EventSliResult};
use crate::slo_metric_counting::SLO_METRIC_COUNT_TIME_LIMIT_SECONDS;
use crate::state::SloRecord;
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_db_ch::{
    format_clickhouse_datetime, wire_value_to_f64, ChParamType, ClickHouseClient, ClickHouseError,
    QuerySettings, Statement, TimeoutOverflowMode,
};
use ou_model_hooks::service_hours::{CountedTime, Period, ServiceHours};
use serde_json::{json, Value};
use sqlx::PgPool;

/// What a report is read from.
#[derive(Debug)]
pub(super) struct ReportSource {
    /// The SLI type as the SLO names it, which may be one this server does not measure.
    pub(super) sli_type: Value,
    /// Why there is nothing to report, when there is not.
    pub(super) no_report: Option<Unmeasurable>,
    /// The hours the SLO is measured over; `None` around the clock.
    pub(super) service_hours: Option<ServiceHours>,
    /// The time whose requests or events were counted for what the SLO measures now.
    counted: Option<Span>,
}

impl ReportSource {
    /// Reads what `slo` measures now; without a database, what the record itself says.
    pub(super) async fn read(
        pool: Option<&PgPool>,
        slo: &SloRecord,
    ) -> Result<Self, PlatformError> {
        let setup = SloSetup::load(pool, slo).await?;
        Ok(Self {
            sli_type: setup
                .as_ref()
                .map_or_else(|| json!(slo.sli_type), |setup| json!(setup.sli_type)),
            no_report: unmeasurable(setup.as_ref(), slo),
            counted: setup.as_ref().and_then(SloSetup::counted),
            service_hours: setup.and_then(|setup| setup.service_hours),
        })
    }

    /// The good and total requests or events of each of `months`, oldest first, as they were
    /// counted for what the SLO measures now: a month nothing was counted in for it has none.
    /// Only the steps that began in `service_time` count.
    pub(super) async fn months(
        &self,
        (pool, clickhouse): (Option<&PgPool>, Option<&ClickHouseClient>),
        slo: &SloRecord,
        months: &[Span],
        service_time: &CountedTime,
    ) -> Result<Vec<EventSliResult>, PlatformError> {
        if pool.is_none() {
            return Ok(months
                .iter()
                .map(|&(start, end)| compute_event_sli(&slo.event_buckets, start, end, None))
                .collect());
        }
        let ranges = ranges_counted(months, self.counted);
        let read: Vec<Span> = ranges.iter().copied().flatten().collect();
        let sums = if read.is_empty() {
            Vec::new()
        } else {
            let clickhouse = clickhouse.ok_or_else(analytics_away)?;
            sum_counted_steps(clickhouse, slo, &read, service_time).await?
        };
        let mut sums = sums.into_iter();
        Ok(ranges
            .into_iter()
            .map(|range| {
                let (good, total) = range.and_then(|_| sums.next()).unwrap_or_default();
                EventSliResult::of(good, total)
            })
            .collect())
    }
}

/// The part of each month inside `counted` (`getRequestRanges`): the steps outside it may hold
/// the counts of something the SLO no longer measures.
fn ranges_counted(months: &[Span], counted: Option<Span>) -> Vec<Option<Span>> {
    months
        .iter()
        .map(|&(start, end)| {
            let (first, last) = counted?;
            let range = (start.max(first), end.min(last));
            (range.0 < range.1).then_some(range)
        })
        .collect()
}

/// The good and total counts of `slo`'s kept steps in each of `ranges`, which follow each
/// other: the newest counts of every step that has both and began in `service_time`.
async fn sum_counted_steps(
    clickhouse: &ClickHouseClient,
    slo: &SloRecord,
    ranges: &[Span],
    service_time: &CountedTime,
) -> Result<Vec<(u64, u64)>, PlatformError> {
    let (Some(&(from, _)), Some(&(_, to))) = (ranges.first(), ranges.last()) else {
        return Ok(Vec::new());
    };
    let mut stmt = Statement::from_sql("SELECT ");
    for (index, &range) in ranges.iter().enumerate() {
        for count in ["good", "total"] {
            if index > 0 || count == "total" {
                stmt.push_sql(", ");
            }
            stmt.push_sql(&format!("sumIf({count}, "));
            push_starts_in(&mut stmt, range);
            stmt.push_sql(&format!(") AS {count}{index}"));
        }
    }
    stmt.push_sql(
        " FROM (SELECT bucketStart, \
         argMaxIf(value, version, metricName = 'good.count') AS good, \
         argMaxIf(value, version, metricName = 'total.count') AS total FROM ",
    );
    stmt.push_identifier(clickhouse.database());
    stmt.push_sql(".SloHistory WHERE projectId = ");
    stmt.push_param(ChParamType::String, slo.project_id.clone());
    stmt.push_sql(" AND sloId = ");
    stmt.push_param(ChParamType::String, slo.id.clone());
    stmt.push_sql(" AND metricName IN ('good.count', 'total.count') AND ");
    push_starts_in(&mut stmt, (from, to));
    if !service_time.is_around_the_clock() {
        stmt.push_sql(&starts_in_one_of(service_time.stretches()));
    }
    stmt.push_sql(
        " GROUP BY bucketStart HAVING countIf(metricName = 'good.count') > 0 \
         AND countIf(metricName = 'total.count') > 0)",
    );
    let settings = QuerySettings {
        max_execution_time_secs: Some(SLO_METRIC_COUNT_TIME_LIMIT_SECONDS),
        timeout_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..QuerySettings::default()
    };
    let unread = |err: ClickHouseError| {
        tracing::warn!(
            error = %err,
            project_id = %slo.project_id,
            slo_id = %slo.id,
            "Failed to sum an SLO's counts for its monthly report."
        );
        analytics_away()
    };
    let rows = clickhouse
        .query_statement_json_values(&stmt, &settings)
        .await
        .map_err(unread)?;
    // An aggregate without GROUP BY always answers one row.
    let row = rows.first().ok_or_else(analytics_away)?;
    let count = |column: String| -> Result<u64, PlatformError> {
        let value = row.get(&column).unwrap_or(&Value::Null);
        let count = wire_value_to_f64(value, &column).map_err(unread)?;
        Ok(count.max(0.0).round() as u64)
    };
    (0..ranges.len())
        .map(|index| {
            Ok((
                count(format!("good{index}"))?,
                count(format!("total{index}"))?,
            ))
        })
        .collect()
}

/// The condition that a step began in one of `stretches`, which are in order: the last of them to
/// begin by then had not ended. That is one look at two lists a step, however long they are.
fn starts_in_one_of(stretches: &[Period]) -> String {
    let Some((first, _)) = stretches.first() else {
        return " AND false".to_string();
    };
    let listed = |moment: fn(&Period) -> DateTime<Utc>| {
        let seconds = stretches.iter().map(|stretch| moment(stretch).timestamp());
        let seconds: Vec<String> = seconds.map(|second| second.to_string()).collect();
        format!("[{}]", seconds.join(","))
    };
    let (begin, end) = (listed(|stretch| stretch.0), listed(|stretch| stretch.1));
    let (step, first) = ("toUnixTimestamp(bucketStart)", first.timestamp());
    format!(
        " AND {step} >= {first} \
         AND {step} < transform(roundDown({step}, {begin}), {begin}, {end}, 0)"
    )
}

fn push_starts_in(stmt: &mut Statement, (from, to): Span) {
    stmt.push_sql("bucketStart >= ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(from));
    stmt.push_sql(" AND bucketStart < ");
    stmt.push_param(ChParamType::DateTime, format_clickhouse_datetime(to));
}
