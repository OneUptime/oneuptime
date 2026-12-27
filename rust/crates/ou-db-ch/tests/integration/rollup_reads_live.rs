//! What a chart or a count reads from a one-minute rollup or a projection is what the rows say, on
//! a real ClickHouse (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`). A window without its end holds every row in it and none beside
//! it, to the millisecond, whichever table answers; one with its end is read in whole minutes.

use crate::grouped_metrics_live::{by_region, figure, START};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    count_in_answer, key_for_container, key_for_host, key_for_k8s_cluster, AggregateRequest,
    AggregationInterval, AggregationType, ClickHouseClient, CompiledQuery, CountRequest,
    LogProjectionRouter, LogProjectionTarget, MetricRollupRouter, MetricRouteTarget,
    MetricRoutingHints, SpanProjectionRouter, SpanProjectionTarget,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const MINUTE: i64 = 60_000;

/// From and to, in milliseconds from [`START`]. The last is short, so its rows are read one by one.
const WINDOWS: [(i64, i64); 5] = [
    (0, 45 * MINUTE),
    (30_250, 45 * MINUTE + 15_750),
    (0, 45 * MINUTE + 1),
    (MINUTE - 1, 45 * MINUTE),
    (7 * MINUTE + 30_500, 21 * MINUTE + 200),
];

/// Whose rows there are: a host, a cluster, a container and a service of each name.
const OWNERS: [&str; 2] = ["a", "b"];

/// What a metric is asked of, and the rollup that answers.
const ROUTES: [(Option<&str>, &str); 5] = [
    (None, "MetricItemAggMV1m"),
    (Some("resource.host.name"), "MetricItemAggMV1mByHostV2"),
    (
        Some("resource.k8s.cluster.name"),
        "MetricItemAggMV1mByK8sCluster",
    ),
    (
        Some("resource.container.id"),
        "MetricItemAggMV1mByContainer",
    ),
    (Some("resource.service.name"), "MetricItemAggMV1mByService"),
];

struct Sent {
    /// Milliseconds from [`START`].
    at: i64,
    owner: &'static str,
    value: f64,
}

/// Rows of each owner around both ends of every window, the seconds and the minutes these fall
/// into, some at one moment, and around minutes in between.
fn sent() -> Vec<Sent> {
    let mut moments = vec![
        5 * MINUTE - 1,
        5 * MINUTE,
        21 * MINUTE - 1,
        30 * MINUTE + 500,
    ];
    for end in WINDOWS.iter().flat_map(|(from, to)| [*from, *to]) {
        let second = end - end.rem_euclid(1_000);
        let minute = end - end.rem_euclid(MINUTE);
        moments.extend([
            end - 1,
            end,
            end + 1,
            second,
            second + 999,
            minute - 1,
            minute,
        ]);
    }
    let mut value = 0.0;
    let mut rows = Vec::new();
    for at in moments {
        for owner in OWNERS {
            value += 0.5;
            rows.push(Sent { at, owner, value });
        }
    }
    rows
}

fn moment(at: i64) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(START.parse::<DateTime<Utc>>()? + Duration::milliseconds(at))
}

/// Writes `rows` to `table`, each at its moment in `time`, with the columns `more` gives it.
async fn write(
    client: &ClickHouseClient,
    table: &str,
    time: &str,
    rows: &[Sent],
    more: impl Fn(&Sent) -> Value,
) -> TestResult {
    let mut lines = String::new();
    for (number, row) in rows.iter().enumerate() {
        let at = moment(row.at)?;
        let mut line = json!({
            "_id": format!("{table}-{number}"),
            "projectId": "p1",
            "primaryEntityId": row.owner,
            time: at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            format!("{time}UnixNano"): at.timestamp_nanos_opt(),
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        if let (Some(line), Value::Object(more)) = (line.as_object_mut(), more(row)) {
            line.extend(more);
        }
        lines.push_str(&format!("{line}\n"));
    }
    client
        .insert_json_each_row_bytes(table, lines.as_bytes())
        .await?;
    Ok(())
}

/// What is asked of the project from `from` up to `to`, by the column `time`.
fn asked(time: &str, (from, to): (i64, i64), includes_end: bool) -> TestResult<Map<String, Value>> {
    let window = json!({ "_type": "InBetween", "includesEnd": includes_end,
        "startValue": moment(from)?.to_rfc3339(), "endValue": moment(to)?.to_rfc3339() });
    let query = json!({ "projectId": "p1", time: window });
    Ok(query.as_object().cloned().unwrap_or_default())
}

async fn answer(client: &ClickHouseClient, compiled: &CompiledQuery) -> TestResult<Vec<Value>> {
    Ok(client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await
        .map_err(|error| format!("{error}\n{}", compiled.statement.sql))?)
}

/// The figures of an answer in `column`, in the order of `time`.
fn figures(rows: &[Value], column: &str, time: &str) -> Vec<f64> {
    let mut found: Vec<(&str, f64)> = rows
        .iter()
        .filter_map(|row| {
            let at = row.get(time).and_then(Value::as_str).unwrap_or_default();
            Some((at, figure(row.get(column)?)?))
        })
        .collect();
    found.sort_by(|one, other| one.0.cmp(other.0));
    found.into_iter().map(|(_, figure)| figure).collect()
}

/// What the rows from `from` up to `to` say, those of `owner` alone when it is named: a figure for
/// each `step` with a row in it.
fn said(
    rows: &[Sent],
    (from, to): (i64, i64),
    owner: Option<&str>,
    how: AggregationType,
    step: Option<i64>,
) -> Vec<f64> {
    let mut steps: BTreeMap<i64, Vec<f64>> = BTreeMap::new();
    for row in rows {
        if (from..to).contains(&row.at) && owner.is_none_or(|owner| owner == row.owner) {
            let step = step.map_or(0, |step| row.at.div_euclid(step));
            steps.entry(step).or_default().push(row.value);
        }
    }
    steps
        .into_values()
        .map(|values| {
            let sum: f64 = values.iter().sum();
            let count = values.len() as f64;
            match how {
                AggregationType::Sum => sum,
                AggregationType::Avg => sum / count,
                AggregationType::Min => values.iter().copied().fold(f64::INFINITY, f64::min),
                AggregationType::Max => values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                _ => count,
            }
        })
        .collect()
}

fn are_the_same(found: &[f64], said: &[f64]) -> bool {
    found.len() == said.len()
        && found
            .iter()
            .zip(said)
            .all(|(found, said)| (found - said).abs() < 1e-9)
}

/// The whole minutes that `from` and `to` fall into, with the one of `to`.
fn whole_minutes((from, to): (i64, i64)) -> (i64, i64) {
    (
        from - from.rem_euclid(MINUTE),
        to - to.rem_euclid(MINUTE) + MINUTE,
    )
}

fn metric_request(
    how: AggregationType,
    interval: AggregationInterval,
    window: (i64, i64),
    includes_end: bool,
    of: Option<&str>,
) -> TestResult<AggregateRequest> {
    let mut request = by_region("cart.size", how)?;
    request.group_by_attribute_keys.clear();
    request.aggregation_interval = Some(interval);
    request.start_timestamp = moment(window.0)?;
    request.end_timestamp = moment(window.1)?;
    request.query.extend(asked("time", window, includes_end)?);
    if let Some(attribute) = of {
        let owned = json!({ attribute: OWNERS[0] });
        request.query.insert("attributes".to_owned(), owned);
    }
    Ok(request)
}

#[tokio::test]
async fn a_metric_is_read_from_a_rollup_as_its_rows_say() -> TestResult {
    let mut tables = vec!["MetricItemV3".to_owned()];
    tables.extend(ROUTES.map(|(_, table)| table.to_owned()));
    tables.extend(ROUTES.map(|(_, table)| format!("{table}_mv")));
    let tables: Vec<&str> = tables.iter().map(String::as_str).collect();
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let rows = sent();
    write(&client, "MetricItemV3", "time", &rows, |row| {
        let mut columns = json!({
            "name": "cart.size",
            "metricPointType": "Gauge",
            "value": row.value,
            "hostEntityKey": key_for_host("p1", row.owner),
            "k8sClusterEntityKey": key_for_k8s_cluster("p1", row.owner),
            "containerEntityKey": key_for_container("p1", row.owner),
            "serviceEntityKey": format!("service-{}", row.owner),
        });
        let named = ROUTES.iter().filter_map(|(attribute, _)| *attribute);
        columns["attributes"] = named
            .map(|name| (name.to_owned(), json!(row.owner)))
            .collect();
        columns
    })
    .await?;

    let router = MetricRollupRouter::new(client.database());
    let hints = MetricRoutingHints {
        service_entity_keys: vec![format!("service-{}", OWNERS[0])],
        ..MetricRoutingHints::default()
    };
    for window in WINDOWS {
        for (attribute, rollup) in ROUTES {
            let owner = attribute.map(|_| OWNERS[0]);
            for how in [
                AggregationType::Sum,
                AggregationType::Avg,
                AggregationType::Min,
                AggregationType::Max,
                AggregationType::Count,
            ] {
                for (interval, step) in [
                    (AggregationInterval::FiveMinutes, Some(5 * MINUTE)),
                    (AggregationInterval::Total, None),
                ] {
                    let request = metric_request(how, interval, window, false, attribute)?;
                    let plan = router.route_aggregate(&request, &hints)?;
                    let read = match &plan.target {
                        MetricRouteTarget::EntityMv { table_name, .. } => *table_name,
                        MetricRouteTarget::GlobalMv { .. } => "MetricItemAggMV1m",
                        _ => "MetricItemV3",
                    };
                    let is_short = window.1 - window.0 < 30 * MINUTE;
                    assert_eq!(read, if is_short { "MetricItemV3" } else { rollup });
                    let answer = answer(&client, &plan.compiled).await?;
                    let (found, said) = (
                        figures(&answer, "value", "time"),
                        said(&rows, window, owner, how, step),
                    );
                    assert!(
                        are_the_same(&found, &said),
                        "{how:?} of {window:?} from {read} by {step:?}: {found:?}, not {said:?}"
                    );
                }
            }

            let (how, total) = (AggregationType::Count, AggregationInterval::Total);
            let request = metric_request(how, total, window, true, attribute)?;
            let plan = router.route_aggregate(&request, &hints)?;
            let found = figures(&answer(&client, &plan.compiled).await?, "value", "time");
            let said = said(&rows, whole_minutes(window), owner, how, None);
            assert!(
                are_the_same(&found, &said),
                "{window:?} with its end from {rollup}: {found:?}, not {said:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn logs_and_spans_are_counted_as_their_rows_say() -> TestResult {
    let (_db, client) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "SpanItemV3"]).await?);
    let rows = sent();
    write(
        &client,
        "LogItemV3",
        "time",
        &rows,
        |_| json!({ "severityText": "Error", "body": "down" }),
    )
    .await?;
    write(
        &client,
        "SpanItemV3",
        "startTime",
        &rows,
        |_| json!({ "traceId": "t", "spanId": "s", "name": "pay", "durationUnixNano": 1 }),
    )
    .await?;
    let (logs, spans) = (
        LogProjectionRouter::new(client.database()),
        SpanProjectionRouter::new(client.database()),
    );
    let of = |query: Map<String, Value>| CountRequest {
        query,
        group_by: Vec::new(),
        exact: false,
    };
    for (window, includes_end) in WINDOWS.iter().flat_map(|w| [(*w, false), (*w, true)]) {
        let holds = if includes_end {
            whole_minutes(window)
        } else {
            window
        };
        let is_short = !includes_end && window.1 - window.0 < 30 * MINUTE;
        for owner in [None, Some(OWNERS[0])] {
            let about = |time: &str| -> TestResult<Map<String, Value>> {
                let mut query = asked(time, window, includes_end)?;
                query.extend(owner.map(|owner| ("primaryEntityId".to_owned(), json!(owner))));
                Ok(query)
            };
            let said = said(&rows, holds, owner, AggregationType::Count, None);

            let plan = logs.route_count(&of(about("time")?))?;
            assert_eq!(plan.target == LogProjectionTarget::Raw, is_short);
            let counted = count_in_answer(&answer(&client, &plan.compiled).await?);
            assert_eq!(counted.map(|count| vec![count as f64]), Some(said.clone()));

            let plan = spans.route_count(&of(about("startTime")?))?;
            assert_eq!(plan.target == SpanProjectionTarget::Raw, is_short);
            let counted = count_in_answer(&answer(&client, &plan.compiled).await?);
            assert_eq!(counted.map(|count| vec![count as f64]), Some(said.clone()));

            // As a chart counts them, for each step of it.
            let mut chart = by_region("", AggregationType::Count)?;
            chart.group_by_attribute_keys.clear();
            chart.start_timestamp = moment(window.0)?;
            chart.end_timestamp = moment(window.1)?;
            chart.query = about("time")?;
            chart.aggregate_column_name = "severityNumber".to_owned();
            let plan = logs.route_aggregate(&chart)?;
            let found = figures(
                &answer(&client, &plan.compiled).await?,
                "severityNumber",
                "time",
            );
            let step = Some(5 * MINUTE);
            assert_eq!(
                found,
                self::said(&rows, holds, owner, AggregationType::Count, step),
                "logs of {window:?}, with its end: {includes_end}"
            );

            chart.query = about("startTime")?;
            chart.aggregate_column_name = "durationUnixNano".to_owned();
            chart.aggregation_timestamp_column_name = "startTime".to_owned();
            chart.aggregation_interval = None;
            let plan = spans.route_aggregate(&chart)?;
            let found = figures(
                &answer(&client, &plan.compiled).await?,
                "durationUnixNano",
                "startTime",
            );
            assert_eq!(
                vec![found.iter().sum::<f64>()],
                said,
                "spans of {window:?}, with its end: {includes_end}"
            );
        }
    }
    Ok(())
}
