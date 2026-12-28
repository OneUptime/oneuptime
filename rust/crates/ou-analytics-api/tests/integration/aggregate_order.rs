//! Which end of an aggregate is answered: the newest buckets first, and those alone where there are
//! more rows than one answer holds, unless the request asks for another order (#17088).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};

use crate::common::{owner_headers, send_json, HeaderCallers, TEST_TENANT_ID};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MEASURED: &str = "oneuptime.incident.time-to-acknowledge";

const METRICS: &str = "/metrics/aggregate";
const LOGS: &str = "/logs/aggregate";
const SPANS: &str = "/span/aggregate";
const EXCEPTIONS: &str = "/exceptions/aggregate";

/// One aggregate from ten to eleven o'clock, by the minute.
struct Read {
    path: &'static str,
    /// What it asks beside the time.
    asked: Value,
    /// How many rows there are for each minute.
    rows_a_minute: u32,
    /// How many rows the answer may hold.
    limit: u32,
}

impl Read {
    fn of(
        path: &'static str,
        aggregation: &str,
        column: &str,
        rows_a_minute: u32,
        more: Value,
    ) -> Self {
        let mut asked = json!({ "aggregationType": aggregation, "aggregateColumnName": column });
        if let (Some(asked), Some(more)) = (asked.as_object_mut(), more.as_object()) {
            asked.extend(more.clone());
        }
        Self {
            path,
            asked,
            rows_a_minute,
            limit: 10_000,
        }
    }

    /// The rows it answers, sorted by time in `direction` if there is one, and whether they were
    /// cut off.
    async fn answered(
        &self,
        router: &Router,
        direction: Option<&str>,
    ) -> Result<(Vec<Value>, bool), Box<dyn std::error::Error>> {
        let time = if self.path == SPANS {
            "startTime"
        } else {
            "time"
        };
        let mut asked = self.asked.clone();
        asked["startTimestamp"] = json!("2026-05-14T10:00:00Z");
        asked["endTimestamp"] = json!("2026-05-14T11:00:00Z");
        asked["aggregationTimestampColumnName"] = json!(time);
        asked["query"][time] = json!({
            "_type": "InBetween",
            "startValue": "2026-05-14T10:00:00Z",
            "endValue": "2026-05-14T11:00:00Z",
        });
        asked["limit"] = json!(self.limit);
        if let Some(direction) = direction {
            asked["sort"] = json!({ time: direction });
        }
        let (status, answer) = send_json(
            router,
            Method::POST,
            self.path,
            &owner_headers(),
            Some(json!({ "aggregateBy": asked })),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{} {asked}: {answer}", self.path);
        let mut answer: Value = serde_json::from_str(&answer)?;
        let Value::Array(rows) = answer["data"].take() else {
            return Err(format!("{asked}: {answer}").into());
        };
        Ok((rows, answer["truncated"] == json!(true)))
    }
}

fn minute(row: Option<&Value>) -> Option<u32> {
    row?["timestamp"].as_str()?.get(14..16)?.parse().ok()
}

/// 200 pods, services, incidents and exceptions with one row each in every minute of an hour.
#[tokio::test]
async fn an_answer_that_is_cut_off_keeps_the_newest_minutes() -> TestResult {
    let tables = [
        "MetricItemV3",
        "MetricItemAggMV1m",
        "MetricItemAggMV1m_mv",
        "MutableMetricItem",
        "LogItemV3",
        "SpanItemV3",
        "ExceptionItemV3",
    ];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let measured = format!("at, ns, '{MEASURED}', 'Incident', toString(number), 1, 1, false");
    for (table, columns, values) in [
        (
            "MetricItemV3",
            "time, timeUnixNano, attributes, name, metricPointType, value",
            "at, ns, map('pod', one), 'pod.cpu', 'Gauge', 1",
        ),
        (
            "MutableMetricItem",
            "time, timeUnixNano, name, primaryEntityType, metricPointId, value, version, isDeleted",
            measured.as_str(),
        ),
        (
            "LogItemV3",
            "time, timeUnixNano, attributes, body",
            "at, ns, map('pod', one), 'started'",
        ),
        (
            "SpanItemV3",
            "startTime, startTimeUnixNano, durationUnixNano, name",
            "at, ns, 1000000, one",
        ),
        (
            "ExceptionItemV3",
            "time, timeUnixNano, fingerprint",
            "at, ns, one",
        ),
    ] {
        clickhouse
            .execute(&format!(
                "INSERT INTO {table} (_id, createdAt, projectId, primaryEntityId, retentionDate, \
                 {columns}) SELECT toString(number), now(), '{TEST_TENANT_ID}', one, \
                 toDateTime('2099-01-01 00:00:00'), {values} FROM (SELECT number, \
                 toString(100 + number % 200) AS one, \
                 toDateTime64('2026-05-14 10:00:07', 9, 'UTC') + 60 * intDiv(number, 200) AS at, \
                 toUnixTimestamp64Nano(at) AS ns FROM numbers(12000))"
            ))
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )));

    let cpu = json!({ "name": "pod.cpu" });
    let by_pod = json!({ "query": cpu, "groupByAttributeKeys": ["pod"] });
    let mut top = by_pod.clone();
    top["topK"] = json!({ "count": 190, "rankBy": "max" });
    let by_entity = json!({ "query": cpu, "groupBy": { "primaryEntityId": true } });
    let from_rows = vec![
        Read::of(METRICS, "Sum", "value", 200, by_pod.clone()),
        Read::of(METRICS, "P95", "value", 200, by_pod),
        Read::of(METRICS, "Sum", "value", 190, top),
        Read::of(
            METRICS,
            "Sum",
            "value",
            200,
            json!({ "query": { "name": MEASURED }, "groupBy": { "primaryEntityId": true } }),
        ),
        Read::of(
            LOGS,
            "Count",
            "severityNumber",
            200,
            json!({ "groupByAttributeKeys": ["pod"] }),
        ),
        Read::of(
            SPANS,
            "P95",
            "durationUnixNano",
            200,
            json!({ "groupBy": { "name": true } }),
        ),
        Read::of(
            EXCEPTIONS,
            "Count",
            "escaped",
            200,
            json!({ "groupBy": { "fingerprint": true } }),
        ),
    ];
    let from_rollups = vec![
        Read::of(METRICS, "Sum", "value", 200, by_entity.clone()),
        Read::of(
            LOGS,
            "Count",
            "severityNumber",
            200,
            json!({ "groupBy": { "primaryEntityId": true } }),
        ),
        Read {
            limit: 10,
            ..Read::of(SPANS, "Count", "durationUnixNano", 1, json!({}))
        },
    ];
    for (reads, are_rolled_up) in [(from_rows, false), (from_rollups, true)] {
        if are_rolled_up {
            // The metric's points are in its rollup alone.
            clickhouse
                .execute("TRUNCATE TABLE MetricItemV3Local")
                .await?;
        }
        for read in reads {
            let minutes = (read.limit - 1) / read.rows_a_minute;
            for (direction, first, last) in [
                (None, 59, 59 - minutes),
                (Some("DESC"), 59, 59 - minutes),
                (Some("ASC"), 0, minutes),
            ] {
                let (rows, is_cut_off) = read.answered(&router, direction).await?;
                let read = format!("{} {} sorted {direction:?}", read.path, read.asked);
                assert_eq!(
                    (minute(rows.first()), minute(rows.last()), is_cut_off),
                    (Some(first), Some(last), true),
                    "{read}"
                );
                let from_first = |row| minute(Some(row)).map(|minute| minute.abs_diff(first));
                assert!(rows.is_sorted_by_key(from_first), "{read}");
            }
        }
    }

    // A rollup is sorted by everything the request names, as the points are.
    let mut by_entity_and_time = by_entity;
    by_entity_and_time["sort"] = json!({ "primaryEntityId": "DESC", "time": "ASC" });
    let (rows, _) = Read::of(METRICS, "Sum", "value", 200, by_entity_and_time)
        .answered(&router, None)
        .await?;
    let some: Vec<_> = rows
        .iter()
        .step_by(59)
        .take(3)
        .map(|row| (row["primaryEntityId"].as_str(), minute(Some(row))))
        .collect();
    assert_eq!(
        some,
        [
            (Some("299"), Some(0)),
            (Some("299"), Some(59)),
            (Some("298"), Some(58))
        ]
    );
    Ok(())
}
