//! What recording rules write of the points, spans and logs a project sent.

use super::*;
use ou_db_ch::{ParamOptions, QuerySettings, Statement};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use sqlx::PgPool;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const KINDS: [RecordingRuleSource; 3] = [
    RecordingRuleSource::Metrics,
    RecordingRuleSource::Traces,
    RecordingRuleSource::Logs,
];

struct Measured {
    _databases: (TestPgDatabase, TestClickHouseDatabase),
    pool: PgPool,
    ch: ClickHouseClient,
    deps: ExecutorDeps,
    project: String,
    /// The start of minute 0, half an hour ago.
    start: DateTime<Utc>,
}

impl Measured {
    async fn new() -> TestResult<Option<Self>> {
        let Some((pg, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let tables = ["MetricItemV3", "SpanItemV3", "LogItemV3"];
        let Some((clickhouse, ch)) = ou_db_ch::testing::fresh_clickhouse_tables(&tables).await?
        else {
            return Ok(None);
        };
        let project = seed_row(&pool, "", "Project", json!({ "name": "Shop" })).await?;
        let minute = Utc::now().timestamp() / 60 - 30;
        Ok(Some(Self {
            _databases: (pg, clickhouse),
            deps: test_deps(pool.clone()).with_clickhouse(ch.clone()),
            pool,
            ch,
            project,
            start: DateTime::from_timestamp(minute * 60, 0).ok_or("no such minute")?,
        }))
    }

    fn at(&self, minute: i64, second: i64) -> DateTime<Utc> {
        self.start + ChronoDuration::minutes(minute) + ChronoDuration::seconds(second)
    }

    /// Stores a point of `orders`, a span and a log, all of `service` at `at`.
    async fn send(&self, at: DateTime<Utc>, service: Uuid, attributes: Value) -> TestResult {
        let time = at.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
        let nanos = at.timestamp_nanos_opt().ok_or("no such time")?;
        for (table, own) in [
            (
                "MetricItemV3",
                json!({ "name": "orders", "value": 1.0, "time": time, "startTime": time, "timeUnixNano": nanos, "startTimeUnixNano": nanos }),
            ),
            (
                "SpanItemV3",
                json!({ "name": "POST /orders", "kind": "SPAN_KIND_SERVER", "statusCode": 1, "traceId": Uuid::new_v4().simple().to_string(), "spanId": "0123456789abcdef", "startTime": time, "endTime": time, "startTimeUnixNano": nanos, "endTimeUnixNano": nanos, "durationUnixNano": 1 }),
            ),
            (
                "LogItemV3",
                json!({ "body": "Order placed", "severityText": "Information", "severityNumber": 9, "time": time, "timeUnixNano": nanos }),
            ),
        ] {
            self.store(table, service, &attributes, own).await?;
        }
        Ok(())
    }

    /// Stores a row of `service` that has the columns of its `own` too.
    async fn store(
        &self,
        table: &str,
        service: Uuid,
        attributes: &Value,
        own: Value,
    ) -> TestResult {
        let kept_until = Utc::now() + ChronoDuration::days(7);
        let keys: Vec<&String> = attributes
            .as_object()
            .into_iter()
            .flat_map(Map::keys)
            .collect();
        let mut row = json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": self.project,
            "primaryEntityId": service.to_string(),
            "attributes": attributes,
            "attributeKeys": keys,
            "retentionDate": kept_until.format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        if let (Some(row), Value::Object(own)) = (row.as_object_mut(), own) {
            row.extend(own);
        }
        self.ch
            .insert_json_each_row_bytes(table, format!("{row}\n").as_bytes())
            .await?;
        Ok(())
    }

    /// A rule that writes the metric `output` and was computed until `until`.
    async fn rule(
        &self,
        kind: RecordingRuleSource,
        output: &str,
        until: DateTime<Utc>,
        definition: Value,
    ) -> TestResult<Uuid> {
        let mut rule = json!({
            "name": output,
            "outputMetricName": output,
            "isEnabled": true,
            "computedUntil": until.to_rfc3339(),
            "definition": definition,
        });
        if !matches!(kind, RecordingRuleSource::Logs) {
            rule["sortOrder"] = json!(1);
        }
        let id = seed_row(&self.pool, &self.project, kind.pg_table(), rule).await?;
        Ok(id.parse()?)
    }

    /// One rule of each kind that counts what it is sent, as `count.0`, `count.1` and `count.2`.
    async fn counts(&self, until: DateTime<Utc>) -> TestResult<Vec<String>> {
        let mut outputs = Vec::new();
        for (index, kind) in KINDS.into_iter().enumerate() {
            let output = format!("count.{index}");
            self.rule(kind, &output, until, counted(kind, json!({})))
                .await?;
            outputs.push(output);
        }
        Ok(outputs)
    }

    /// Runs the jobs of the three kinds as if it was `now`.
    async fn compute(&self, now: DateTime<Utc>) -> TestResult {
        for kind in KINDS {
            compute_recording_rules(&self.deps, kind, &JobDeadline::none(), now).await?;
        }
        Ok(())
    }

    /// `(minute, value it is grouped by, value)` of each point of the metric `output`.
    async fn written(&self, output: &str) -> TestResult<Vec<(i64, String, f64)>> {
        let mut query = Statement::from_sql(
            "SELECT toString(toUnixTimestamp(time)) AS at, toFloat64(value) AS value, attributes FROM ",
        );
        query.push_identifier(self.ch.database());
        query.push_sql(".MetricItemV3 WHERE projectId = ");
        query.push_text_param(&self.project, ParamOptions::plain());
        query.push_sql(" AND name = ");
        query.push_text_param(output, ParamOptions::plain());
        let rows = self
            .ch
            .query_readonly_statement_json_values(&query, &QuerySettings::default())
            .await?;
        let mut points = Vec::new();
        for row in rows {
            let at: i64 = row["at"]
                .as_str()
                .ok_or("a point without a time")?
                .parse()?;
            let group = row["attributes"]
                .as_object()
                .into_iter()
                .flatten()
                .find(|(key, _)| !key.starts_with("oneuptime.derived."))
                .and_then(|(_, value)| value.as_str());
            points.push((
                (at - self.start.timestamp()) / 60,
                group.unwrap_or("").to_string(),
                row["value"].as_f64().ok_or("a point without a value")?,
            ));
        }
        points.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        Ok(points)
    }
}

/// The definition of a rule of `kind` that counts, with `with` on top: on its source, or on the
/// filter of a log rule.
fn counted(kind: RecordingRuleSource, with: Value) -> Value {
    let mut counted = match kind {
        RecordingRuleSource::Logs => return json!({ "aggregationType": "Count", "filter": with }),
        RecordingRuleSource::Metrics => json!({ "alias": "A", "metricName": "orders" }),
        RecordingRuleSource::Traces => json!({ "alias": "A" }),
    };
    counted["aggregationType"] = json!("Count");
    if let (Some(counted), Value::Object(with)) = (counted.as_object_mut(), with) {
        counted.extend(with);
    }
    json!({ "expression": "A", "sources": [counted] })
}

fn point(minute: i64, group: &str, value: f64) -> (i64, String, f64) {
    (minute, group.to_string(), value)
}

#[tokio::test]
async fn a_minute_is_computed_when_its_late_points_are_there() -> TestResult {
    let Some(measured) = Measured::new().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let outputs = measured.counts(measured.at(0, 0)).await?;
    measured
        .send(measured.at(0, 10), service, json!({}))
        .await?;
    // The job of the metric rules runs at the eighth second of a minute.
    measured.compute(measured.at(1, 8)).await?;
    // Agents send what they measured every ten to thirty seconds: this point comes 20 seconds
    // after its minute has ended.
    measured.compute(measured.at(1, 20)).await?;
    measured
        .send(measured.at(0, 59), service, json!({}))
        .await?;
    measured.compute(measured.at(1, 29)).await?;
    for output in &outputs {
        assert!(measured.written(output).await?.is_empty(), "{output}");
    }

    measured.compute(measured.at(1, 30)).await?;
    measured.compute(measured.at(1, 38)).await?;
    measured.compute(measured.at(2, 8)).await?;
    for output in &outputs {
        let written = measured.written(output).await?;
        assert_eq!(written, vec![point(0, "", 2.0)], "{output}");
    }
    Ok(())
}

#[tokio::test]
async fn a_rule_of_the_version_before_goes_on_without_a_gap_or_a_second_point() -> TestResult {
    let Some(measured) = Measured::new().await? else {
        return Ok(());
    };
    // The version before had just written minute 0, eight seconds after its end.
    let outputs = measured.counts(measured.at(1, 0)).await?;
    measured
        .send(measured.at(0, 10), Uuid::new_v4(), json!({}))
        .await?;
    measured
        .send(measured.at(1, 10), Uuid::new_v4(), json!({}))
        .await?;
    for minute in 1..=4 {
        measured.compute(measured.at(minute, 8)).await?;
    }
    for output in &outputs {
        let written = measured.written(output).await?;
        assert_eq!(
            written,
            vec![point(1, "", 1.0), point(2, "", 0.0)],
            "{output}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_rule_keeps_to_an_attribute_of_any_name() -> TestResult {
    let Some(measured) = Measured::new().await? else {
        return Ok(());
    };
    let keys = ["odd key", "@http.status", "kunde.größe"];
    for (index, value) in ["/a", "/b", "/b"].into_iter().enumerate() {
        let attributes: Map<String, Value> = keys
            .iter()
            .map(|key| (key.to_string(), json!(value)))
            .collect();
        let at = measured.at(0, i64::try_from(index)?);
        measured
            .send(at, Uuid::new_v4(), Value::Object(attributes))
            .await?;
    }
    measured
        .send(measured.at(0, 9), Uuid::new_v4(), json!({}))
        .await?;

    let until = measured.at(0, 0);
    for (index, key) in keys.into_iter().enumerate() {
        let single = json!({ "filterAttributeKey": key, "filterAttributeValue": "/a" });
        let listed = json!([{ "key": format!(" {key}"), "value": " /a " }]);
        for (output, kind, with) in [
            ("metric", RecordingRuleSource::Metrics, single.clone()),
            ("trace", RecordingRuleSource::Traces, single),
            (
                "trace.listed",
                RecordingRuleSource::Traces,
                json!({ "filterAttributes": listed }),
            ),
            (
                "log",
                RecordingRuleSource::Logs,
                json!({ "attributeFilters": listed }),
            ),
        ] {
            let output = format!("{output}.{index}");
            measured
                .rule(kind, &output, until, counted(kind, with))
                .await?;
        }
        for (output, kind) in ["metric", "trace", "log"].into_iter().zip(KINDS) {
            let mut grouped = counted(kind, json!({}));
            grouped["groupByAttribute"] = json!(key);
            grouped["groupByAttributes"] = json!([key]);
            measured
                .rule(kind, &format!("{output}.by.{index}"), until, grouped)
                .await?;
        }
    }
    measured.compute(measured.at(1, 30)).await?;

    for (index, key) in keys.into_iter().enumerate() {
        for output in ["metric", "trace", "trace.listed", "log"] {
            let written = measured.written(&format!("{output}.{index}")).await?;
            assert_eq!(
                written,
                vec![point(0, "", 1.0)],
                "{output} where {key} is /a"
            );
        }
        for output in ["metric", "trace", "log"] {
            let written = measured.written(&format!("{output}.by.{index}")).await?;
            let expected = [("", 1.0), ("/a", 1.0), ("/b", 2.0)];
            let expected: Vec<_> = expected.map(|(group, value)| point(0, group, value)).into();
            assert_eq!(written, expected, "{output} by {key}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_rule_that_lost_a_part_of_its_filter_does_not_count_everything() -> TestResult {
    let Some(measured) = Measured::new().await? else {
        return Ok(());
    };
    let (checkout, search) = (Uuid::new_v4(), Uuid::new_v4());
    for (second, service) in [(1, checkout), (2, checkout), (3, search)] {
        measured
            .send(measured.at(0, second), service, json!({}))
            .await?;
    }
    let until = measured.at(0, 0);
    let services = json!([{ "_type": "ObjectID", "value": checkout.to_string().to_uppercase() }]);
    let of_checkout = counted(
        RecordingRuleSource::Logs,
        json!({ "telemetryServiceIds": services }),
    );
    measured
        .rule(RecordingRuleSource::Logs, "checkout", until, of_checkout)
        .await?;
    let mut incomplete = Vec::new();
    for (index, (kind, with)) in [
        (RecordingRuleSource::Metrics, json!({ "metricName": " " })),
        (
            RecordingRuleSource::Logs,
            json!({ "telemetryServiceIds": [{ "name": "Checkout" }] }),
        ),
        (
            RecordingRuleSource::Logs,
            json!({ "attributeFilters": [{ "key": "region" }] }),
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let output = format!("incomplete.{index}");
        let rule = measured
            .rule(kind, &output, until, counted(kind, with))
            .await?;
        incomplete.push((kind, output, rule));
    }
    measured.compute(measured.at(1, 30)).await?;

    assert_eq!(measured.written("checkout").await?, vec![point(0, "", 2.0)]);
    for (kind, output, rule) in incomplete {
        assert!(measured.written(&output).await?.is_empty(), "{output}");
        // Once it is completed, it goes on from here.
        let computed_until: Option<DateTime<Utc>> =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                r#"SELECT "computedUntil" FROM "{}" WHERE "_id" = $1"#,
                kind.pg_table()
            )))
            .bind(rule)
            .fetch_one(&measured.pool)
            .await?;
        assert_eq!(computed_until, Some(until), "{output}");
    }
    Ok(())
}

/// A data point of a gauge or a counter is one value. A percentile of such values lies between two
/// of them, and all data points count, also the one that only says that its series ended.
#[tokio::test]
async fn a_gauge_and_a_counter_are_recorded_by_their_values() -> TestResult {
    let Some(measured) = Measured::new().await? else {
        return Ok(());
    };
    let metrics = [
        ("queue.size", json!("Gauge")),
        ("orders.placed", json!("Sum")),
        ("own.measurement", Value::Null),
        // Not a bucket of a histogram, though its name could be that of one.
        ("requests_by_time_bucket", json!("Gauge")),
    ];
    let service = Uuid::new_v4();
    for (name, point_type) in &metrics {
        for (second, host, value) in [
            (1, "a", Some(10.0)),
            (2, "a", Some(20.0)),
            (3, "b", Some(40.0)),
            (4, "a", None),
        ] {
            let at = measured.at(0, second);
            let point = json!({
                "name": name, "metricPointType": point_type, "value": value,
                "time": at.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
                "timeUnixNano": at.timestamp_nanos_opt().ok_or("no such time")?,
            });
            measured
                .store("MetricItemV3", service, &json!({ "host": host }), point)
                .await?;
        }
    }
    // Of all hosts, of the first and of the second.
    let figures = [
        ("Sum", [70.0, 30.0, 40.0]),
        ("Avg", [70.0 / 3.0, 15.0, 40.0]),
        ("Count", [4.0, 3.0, 1.0]),
        ("Min", [10.0, 10.0, 40.0]),
        ("Max", [40.0, 20.0, 40.0]),
        ("P50", [20.0, 15.0, 40.0]),
        ("P75", [30.0, 17.5, 40.0]),
        ("P90", [36.0, 19.0, 40.0]),
        ("P95", [38.0, 19.5, 40.0]),
        ("P99", [39.6, 19.9, 40.0]),
    ];
    for (name, _) in &metrics {
        for (aggregation, _) in figures {
            let source =
                json!({ "alias": "A", "metricName": name, "aggregationType": aggregation });
            let mut definition = json!({ "expression": "A", "sources": [source] });
            for output in ["all", "by.host"] {
                let output = format!("{name}.{aggregation}.{output}").to_lowercase();
                measured
                    .rule(
                        RecordingRuleSource::Metrics,
                        &output,
                        measured.at(0, 0),
                        definition.clone(),
                    )
                    .await?;
                definition["groupByAttribute"] = json!("host");
            }
        }
    }
    measured.compute(measured.at(1, 30)).await?;

    let rounded = |value: f64| (value * 1e9).round() / 1e9;
    for (name, _) in &metrics {
        for (aggregation, [all, first, second]) in figures {
            for (output, expected) in [
                ("all", vec![point(0, "", all)]),
                ("by.host", vec![point(0, "a", first), point(0, "b", second)]),
            ] {
                let output = format!("{name}.{aggregation}.{output}").to_lowercase();
                let [written, expected] =
                    [measured.written(&output).await?, expected].map(|points| {
                        points
                            .into_iter()
                            .map(|(minute, host, value)| (minute, host, rounded(value)))
                            .collect::<Vec<_>>()
                    });
                assert_eq!(written, expected, "{output}");
            }
        }
    }
    Ok(())
}

#[test]
fn a_trace_rule_takes_each_attribute_once_and_the_listed_one_first() {
    let source = json!({
        "filterAttributes": [
            { "key": " region ", "value": " eu " },
            { "key": "", "value": "x" },
            { "key": "tier", "value": " " },
            { "key": "retries", "value": 3 },
        ],
        "filterAttributeKey": "region",
        "filterAttributeValue": "us",
    });
    let expected = [("region", "eu"), ("retries", "3")]
        .map(|(key, value)| (key.to_string(), value.to_string()));
    assert_eq!(trace_attribute_filters(&source), expected);
}
