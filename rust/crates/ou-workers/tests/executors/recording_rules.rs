//! The recording rules' jobs on the databases a new installation has: what a rule's definition
//! holds is compared with the stored values, whatever characters it is written with, and a rule
//! reads its own project's telemetry.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::fixtures::{deps, run_job, TestResult};

const METRIC_RULES: &str = "Metrics:ComputeRecordingRules";
const LOG_RULES: &str = "Logs:ComputeRecordingRules";
const TRACE_RULES: &str = "Traces:ComputeRecordingRules";

/// Text that ends a quoted value where only its quotes are doubled, or only escaped, and goes on
/// as a condition every row meets.
const QUOTED: [&str; 4] = [
    r"cpu\' OR 1=1 OR name = \'",
    "cpu' OR 1=1 OR name = '",
    r"cpu\\' OR 1=1 OR name = \\'",
    r"cpu\",
];

async fn project(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, $1, $2) RETURNING _id"#,
    )
    .bind(name)
    .bind(format!("{name}-{}", Uuid::new_v4()))
    .fetch_one(pool)
    .await
}

async fn rule(
    pool: &PgPool,
    table: &str,
    project: Uuid,
    output: &str,
    definition: &Value,
    target_at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    // Computed up to ten minutes ago: the job's next window takes in the minute the records
    // were stored in, however long the set-up took on a busy machine.
    let sql = format!(
        r#"INSERT INTO "{table}" (version, "projectId", name, "outputMetricName", definition,
                                  "computedUntil")
           VALUES (1, $1, $2, $2, $3, $4) RETURNING _id"#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project)
        .bind(output)
        .bind(definition)
        .bind(target_at - Duration::minutes(10))
        .fetch_one(pool)
        .await
}

/// A time in the last minute that ended half a minute ago or more, the one a new rule computes
/// first.
fn last_minute() -> DateTime<Utc> {
    let minute = (Utc::now().timestamp() - 30) / 60 * 60;
    DateTime::from_timestamp(minute, 0).unwrap_or_default() - Duration::seconds(30)
}

fn bucket_epoch(at: DateTime<Utc>) -> i64 {
    (at.timestamp() / 60) * 60
}

fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// `rows`, each a project, its columns and their values, in `table` at `target_at`.
async fn stored(
    ch: &ClickHouseClient,
    table: &str,
    time_columns: &[&str],
    target_at: DateTime<Utc>,
    rows: &[(Uuid, Value)],
) -> TestResult {
    let at = clickhouse_time(target_at);
    let kept_until = clickhouse_time(Utc::now() + Duration::days(10));
    let mut body = String::new();
    for (project, columns) in rows {
        let mut row = columns.clone();
        row["projectId"] = json!(project.to_string());
        row["_id"] = json!(Uuid::new_v4().to_string());
        row["retentionDate"] = json!(kept_until);
        for column in time_columns {
            row[*column] = json!(at);
        }
        body.push_str(&row.to_string());
        body.push('\n');
    }
    ch.insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// What the rules of `project` wrote: `(at_target_minute, other_minutes)` so tests can verify
/// both exact matched values at `target_at` and `#12648` zero-over-no-points on empty minutes.
async fn written(
    ch: &ClickHouseClient,
    project: Uuid,
    outputs: &str,
    target_at: DateTime<Utc>,
) -> Result<(Vec<(String, f64)>, Vec<(String, f64)>), Box<dyn std::error::Error>> {
    let target_bucket = bucket_epoch(target_at);
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT name, toUnixTimestamp(time) AS bucket_epoch, value FROM MetricItemV3 WHERE projectId = '{project}' AND startsWith(name, '{outputs}') ORDER BY name, bucket_epoch, value"
        ))
        .await?;
    let mut at_target = Vec::new();
    let mut other_minutes = Vec::new();
    for row in &rows {
        let name = row["name"].as_str().unwrap_or_default().to_string();
        let value = row["value"].as_f64().unwrap_or(f64::NAN);
        let epoch = row["bucket_epoch"]
            .as_i64()
            .or_else(|| row["bucket_epoch"].as_str().and_then(|s| s.parse().ok()))
            .unwrap_or(-1);
        if epoch == target_bucket {
            at_target.push((name, value));
        } else {
            other_minutes.push((name, value));
        }
    }
    Ok((at_target, other_minutes))
}

async fn run(deps: &ExecutorDeps, job: &str) -> TestResult {
    run_job(deps, job, JobDeadline::none()).await?;
    Ok(())
}

/// Whether every rule of `table` was computed: a query ClickHouse refuses puts it back.
async fn all_computed(pool: &PgPool, table: &str) -> Result<bool, sqlx::Error> {
    // Each rule starts ten minutes back (`rule`): one the job ran reaches the last minute.
    let sql = format!(
        r#"SELECT bool_and("computedUntil" > NOW() - INTERVAL '9 minutes') FROM "{table}""#
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_metric_rule_reads_the_metric_it_names_in_its_own_project() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(ch.clone());
    let own = project(&pool, "own").await?;
    let other = project(&pool, "other").await?;

    let target_at = last_minute();
    let mut rows = vec![
        (
            own,
            json!({ "name": "cpu", "value": 3.0, "attributes": { "host": "a" } }),
        ),
        (
            own,
            json!({ "name": "memory", "value": 100.0, "attributes": {} }),
        ),
        (
            other,
            json!({ "name": "cpu", "value": 7000.0, "attributes": { "host": "a" } }),
        ),
    ];
    // A metric, an attribute and its value may be named with any character: each rule below reads
    // what it names. A metric is stored in lower case.
    for (index, name) in QUOTED.into_iter().enumerate() {
        rows.push((
            own,
            json!({ "name": name.to_lowercase(), "value": 10.0 + index as f64, "attributes": {} }),
        ));
        rows.push((
            own,
            json!({
                "name": "disk", "value": 20.0 + index as f64,
                "attributes": { "host": name, (name): "a" },
            }),
        ));
    }
    stored(&ch, "MetricItemV3", &["time"], target_at, &rows).await?;

    let source = |fields: Value| json!({ "sources": [fields], "expression": "A" });
    rule(
        &pool,
        "MetricRecordingRule",
        own,
        "out_plain",
        &source(json!({ "alias": "A", "metricName": "cpu", "aggregationType": "Sum" })),
        target_at,
    )
    .await?;
    for (index, name) in QUOTED.iter().enumerate() {
        rule(
            &pool,
            "MetricRecordingRule",
            own,
            &format!("out_name_{index}"),
            &source(json!({ "alias": "A", "metricName": name, "aggregationType": "Sum" })),
            target_at,
        )
        .await?;
        rule(
            &pool,
            "MetricRecordingRule",
            own,
            &format!("out_value_{index}"),
            &source(json!({
                "alias": "A", "metricName": "disk", "aggregationType": "Sum",
                "filterAttributeKey": "host", "filterAttributeValue": name,
            })),
            target_at,
        )
        .await?;
        rule(
            &pool,
            "MetricRecordingRule",
            own,
            &format!("out_key_{index}"),
            &source(json!({
                "alias": "A", "metricName": "disk", "aggregationType": "Sum",
                "filterAttributeKey": name, "filterAttributeValue": "a",
            })),
            target_at,
        )
        .await?;
    }

    run(&deps, METRIC_RULES).await?;

    let mut expected = Vec::new();
    for (prefix, first) in [("out_key", 20.0), ("out_name", 10.0), ("out_value", 20.0)] {
        for index in 0..QUOTED.len() {
            expected.push((format!("{prefix}_{index}"), first + index as f64));
        }
    }
    expected.push(("out_plain".to_string(), 3.0));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    let (at_target, other_minutes) = written(&ch, own, "out_", target_at).await?;
    assert_eq!(at_target, expected);
    // Ungrouped Sum emits 0.0 for empty catch-up minutes (#12648).
    assert!(!other_minutes.is_empty());
    assert!(other_minutes.iter().all(|(_, v)| *v == 0.0));
    assert!(all_computed(&pool, "MetricRecordingRule").await?);
    Ok(())
}

#[tokio::test]
async fn log_and_trace_rules_compare_what_they_filter_by() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(ch.clone());
    let own = project(&pool, "own").await?;
    let other = project(&pool, "other").await?;
    let target_at = last_minute();

    // Ids are stored in lower case, and a rule's are compared so.
    let log = |body: &str, severity: &str| {
        json!({
            "body": body, "severityText": severity, "primaryEntityId": body.to_lowercase(),
            "attributes": { "user": body, "ms": "5" },
        })
    };
    let span = |name: &str| {
        json!({
            "name": name, "kind": name, "statusCode": 2, "durationUnixNano": 2_000_000_000u64,
            "traceId": "t", "spanId": "s", "attributes": { "user": name },
        })
    };
    let mut logs = vec![(own, log("plain", "Error")), (other, log("plain", "Error"))];
    let mut spans = vec![(own, span("plain")), (other, span("plain"))];
    for text in QUOTED {
        logs.push((own, log(text, text)));
        spans.push((own, span(text)));
    }
    stored(&ch, "LogItemV3", &["time"], target_at, &logs).await?;
    stored(
        &ch,
        "SpanItemV3",
        &["startTime", "endTime"],
        target_at,
        &spans,
    )
    .await?;

    for (index, text) in QUOTED.iter().enumerate() {
        for (field, filter) in [
            ("body", json!({ "body": text })),
            ("severity", json!({ "severityTexts": [text] })),
            ("service", json!({ "telemetryServiceIds": [text] })),
            (
                "attribute",
                json!({ "attributeFilters": [{ "key": "user", "value": text }] }),
            ),
        ] {
            rule(
                &pool,
                "LogRecordingRule",
                own,
                &format!("log_{field}_{index}"),
                &json!({ "aggregationType": "Count", "filter": filter }),
                target_at,
            )
            .await?;
        }
        for (field, filter) in [
            ("kind", json!({ "spanKind": text })),
            (
                "attribute",
                json!({ "filterAttributes": [{ "key": "user", "value": text }] }),
            ),
            (
                "single",
                json!({ "filterAttributeKey": "user", "filterAttributeValue": text }),
            ),
        ] {
            let mut source = filter;
            source["alias"] = json!("A");
            source["aggregationType"] = json!("Count");
            rule(
                &pool,
                "TraceRecordingRule",
                own,
                &format!("span_{field}_{index}"),
                &json!({ "sources": [source], "expression": "A" }),
                target_at,
            )
            .await?;
        }
    }
    // What a rule measures and groups by, with every aggregation its form offers.
    for aggregation in [
        "Sum", "Avg", "Min", "Max", "P50", "P75", "P90", "P95", "P99",
    ] {
        rule(
            &pool,
            "LogRecordingRule",
            own,
            &format!("log_ms_{aggregation}"),
            &json!({
                "aggregationType": aggregation, "valueAttribute": "ms",
                "groupByAttributes": ["user"], "filter": { "body": "plain" },
            }),
            target_at,
        )
        .await?;
    }
    rule(
        &pool,
        "TraceRecordingRule",
        own,
        "span_matching",
        &json!({
            "sources": [
                { "alias": "A", "aggregationType": "AvgDurationSeconds", "spanNameRegex": "^pl.in$" },
                { "alias": "B", "aggregationType": "ErrorCount", "spanNameRegex": "^plain\u{e9}?$" },
            ],
            "expression": "A * 10 + B", "groupByAttribute": "user",
        }),
        target_at,
    )
    .await?;

    run(&deps, LOG_RULES).await?;
    run(&deps, TRACE_RULES).await?;

    // Each rule found the one record it names, never the others. A body is searched: the last
    // text is the start of two more.
    let (logged, logged_other) = written(&ch, own, "log_", target_at).await?;
    assert_eq!(logged.len(), QUOTED.len() * 4 + 9, "{logged:?}");
    for (name, value) in &logged {
        let expected = match name.as_str() {
            "log_body_3" => 3.0,
            name if name.starts_with("log_ms_") => 5.0,
            _ => 1.0,
        };
        assert_eq!(*value, expected, "{name}");
    }
    // Ungrouped log Count emits 0.0 on empty minutes (#12648); grouped log_ms_* never does.
    assert!(!logged_other.is_empty());
    assert!(logged_other
        .iter()
        .all(|(name, v)| !name.starts_with("log_ms_") && *v == 0.0));

    let (traced, traced_other) = written(&ch, own, "span_", target_at).await?;
    assert_eq!(traced.len(), QUOTED.len() * 3 + 1, "{traced:?}");
    for (name, value) in &traced {
        let expected = if name == "span_matching" { 21.0 } else { 1.0 };
        assert_eq!(*value, expected, "{name}");
    }
    // Ungrouped trace Count emits 0.0 on empty minutes (#12648); grouped span_matching never does.
    assert!(!traced_other.is_empty());
    assert!(traced_other
        .iter()
        .all(|(name, v)| name != "span_matching" && *v == 0.0));
    assert!(all_computed(&pool, "LogRecordingRule").await?);
    assert!(all_computed(&pool, "TraceRecordingRule").await?);
    Ok(())
}

/// What the list of metrics says of `project`'s: the name, the description and the unit.
async fn listed(pool: &PgPool, project: Uuid) -> Result<Vec<[String; 3]>, sqlx::Error> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        r#"SELECT name, COALESCE(description, ''), COALESCE(unit, '') FROM "MetricType"
           WHERE "projectId" = $1 ORDER BY name"#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(name, description, unit)| [name, description, unit])
        .collect())
}

/// Who finds the metric of a rule in a list later reads there what was written about the rule, or
/// else which rule writes it (#17998).
#[tokio::test]
async fn the_metric_of_a_rule_says_what_it_is_for_or_which_rule_writes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(ch);
    let own = project(&pool, "own").await?;
    let target_at = last_minute();

    // Over nothing a sum and a count are 0, so each of these writes points.
    let count = json!({ "aggregationType": "Count", "unit": "lines" });
    let of = |aggregation: &str| {
        let source = json!({ "alias": "A", "metricName": "cpu", "aggregationType": aggregation });
        json!({ "sources": [source], "expression": "A" })
    };
    let kinds = [
        ("LogRecordingRule", LOG_RULES, "out_logs", count),
        (
            "MetricRecordingRule",
            METRIC_RULES,
            "out_metrics",
            of("Sum"),
        ),
        ("TraceRecordingRule", TRACE_RULES, "out_spans", of("Count")),
    ];
    for (table, _, output, definition) in &kinds {
        rule(&pool, table, own, output, definition, target_at).await?;
    }

    let by_rule = |name: &str| {
        [
            [
                "out_logs".to_string(),
                format!("Written every minute by the log recording rule \"{name}\" from the logs it matches: count."),
                "lines".to_string(),
            ],
            [
                "out_metrics".to_string(),
                format!("Written every minute by the metric recording rule \"{name}\"."),
                String::new(),
            ],
            [
                "out_spans".to_string(),
                format!("Written every minute by the trace recording rule \"{name}\"."),
                String::new(),
            ],
        ]
    };
    let as_written = |description: &str| {
        by_rule("").map(|[output, _, unit]| [output, description.to_string(), unit])
    };
    // It follows the rule: what is written about it, another text, and none again.
    for (name, description, expected) in [
        ("Failed payments", None, by_rule("Failed payments")),
        (
            "Failed payments",
            Some("What the shop lost."),
            as_written("What the shop lost."),
        ),
        (
            "Failed payments",
            Some("Payments that failed."),
            as_written("Payments that failed."),
        ),
        ("Lost payments", Some(" "), by_rule("Lost payments")),
    ] {
        for (table, job, ..) in &kinds {
            let sql = format!(
                r#"UPDATE "{table}" SET name = $1, description = $2, "computedUntil" = $3"#
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(name)
                .bind(description)
                .bind(target_at - Duration::minutes(10))
                .execute(&pool)
                .await?;
            run(&deps, job).await?;
        }
        assert_eq!(listed(&pool, own).await?, expected);
    }
    Ok(())
}

/// The log explorer and the logs monitors find a text in any case, whatever its letters: a rule
/// for the same text counts the same lines (#17998).
#[tokio::test]
async fn a_log_rule_counts_a_text_in_any_case_whatever_its_letters() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(ch.clone());
    let own = project(&pool, "own").await?;
    let target_at = last_minute();

    let texts = [
        ("log_cyrillic", "ошибка", "ОШИБКА соединения"),
        ("log_german", "Überlast", "Server: ÜBERLAST"),
        ("log_french", "échec", "ÉCHEC du paiement"),
        ("log_plain", "payment failed", "Payment FAILED"),
    ];
    let mut logs = Vec::new();
    for (output, text, in_capitals) in texts {
        for body in [text, in_capitals] {
            logs.push((
                own,
                json!({ "body": body, "severityText": "Error", "attributes": {} }),
            ));
        }
        let definition = json!({ "aggregationType": "Count", "filter": { "body": text } });
        rule(
            &pool,
            "LogRecordingRule",
            own,
            output,
            &definition,
            target_at,
        )
        .await?;
    }
    stored(&ch, "LogItemV3", &["time"], target_at, &logs).await?;

    run(&deps, LOG_RULES).await?;

    let (counted, _) = written(&ch, own, "log_", target_at).await?;
    let mut expected = texts.map(|(output, ..)| (output.to_string(), 2.0));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(counted, expected);
    Ok(())
}

/// The forms propose `service.name` for **Group By**, which a resource sends: a rule reads an
/// attribute of the record itself, or where it has none of that name, its resource's. A key that is
/// filtered on is found in any case.
#[tokio::test]
async fn a_rule_reads_an_attribute_that_the_resource_sends() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_clickhouse(ch.clone());
    let own = project(&pool, "own").await?;
    let target_at = last_minute();

    // The last one says itself which service and environment it is of.
    let sent = [("checkout", "production", 2), ("checkout", "staging", 3)].map(
        |(service, environment, depth)| {
            json!({
                "resource.service.name": service, "resource.queue.depth": depth.to_string(),
                "resource.Deployment.Environment": environment,
            })
        },
    );
    let mut sent = sent.to_vec();
    sent.push(json!({
        "resource.service.name": "gateway", "service.name": "payments",
        "resource.queue.depth": "5", "resource.Deployment.Environment": "staging",
        "deployment.environment": "production",
    }));
    let at: &[&str] = &["time"];
    let from_to: &[&str] = &["startTime", "endTime"];
    let span = json!({ "name": "GET /", "traceId": "t", "spanId": "s" });
    for (table, times, columns) in [
        ("MetricItemV3", at, json!({ "name": "cpu", "value": 1.0 })),
        ("LogItemV3", at, json!({ "body": "paid" })),
        ("SpanItemV3", from_to, span),
    ] {
        let rows: Vec<(Uuid, Value)> = sent
            .iter()
            .map(|attributes| {
                let keys = attributes
                    .as_object()
                    .into_iter()
                    .flat_map(|map| map.keys());
                let mut row = columns.clone();
                row["attributeKeys"] = json!(keys.collect::<Vec<_>>());
                row["attributes"] = attributes.clone();
                (own, row)
            })
            .collect();
        stored(&ch, table, times, target_at, &rows).await?;
    }

    let filter = json!([{ "key": "deployment.environment", "value": "production" }]);
    let log_rule = |aggregation: &str, key: &str| {
        json!({
            "aggregationType": aggregation, "valueAttribute": "queue.depth",
            "groupByAttributes": [key], "filter": { "attributeFilters": filter },
        })
    };
    let metric_rule = |key: &str| {
        json!({
            "sources": [{
                "alias": "A", "metricName": "cpu", "aggregationType": "Sum",
                "filterAttributeKey": "deployment.environment",
                "filterAttributeValue": "production",
            }],
            "expression": "A", "groupByAttribute": key,
        })
    };
    let trace_rule = |key: &str| {
        json!({
            "sources": [{
                "alias": "A", "aggregationType": "Count", "filterAttributes": filter,
            }],
            "expression": "A", "groupByAttribute": key,
        })
    };
    let bare = "service.name";
    let of_resource = "resource.service.name";
    for (table, output, definition) in [
        ("LogRecordingRule", "log_count", log_rule("Count", bare)),
        ("LogRecordingRule", "log_depth", log_rule("Sum", bare)),
        (
            "LogRecordingRule",
            "log_of_resource",
            log_rule("Count", of_resource),
        ),
        ("MetricRecordingRule", "metric_sum", metric_rule(bare)),
        (
            "MetricRecordingRule",
            "metric_of_resource",
            metric_rule(of_resource),
        ),
        ("TraceRecordingRule", "span_count", trace_rule(bare)),
        (
            "TraceRecordingRule",
            "span_of_resource",
            trace_rule(of_resource),
        ),
    ] {
        rule(&pool, table, own, output, &definition, target_at).await?;
    }
    for job in [LOG_RULES, METRIC_RULES, TRACE_RULES] {
        run(&deps, job).await?;
    }

    let written: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT name, attributes['{bare}'] AS service, attributes['{of_resource}'] AS of_resource, value \
             FROM MetricItemV3 WHERE projectId = '{own}' AND name != 'cpu' ORDER BY name, service, of_resource"
        ))
        .await?;
    let written: Vec<(&str, &str, &str, f64)> = written
        .iter()
        .map(|row| {
            let text = |name: &str| row[name].as_str().unwrap_or_default();
            let value = row["value"].as_f64().unwrap_or(f64::NAN);
            (text("name"), text("service"), text("of_resource"), value)
        })
        .collect();
    let of_each = |name: &'static str, first: f64, last: f64| {
        [(name, "checkout", "", first), (name, "payments", "", last)]
    };
    let of_each_resource =
        |name: &'static str| [(name, "", "checkout", 1.0), (name, "", "gateway", 1.0)];
    let expected = [
        of_each("log_count", 1.0, 1.0),
        of_each("log_depth", 2.0, 5.0),
        of_each_resource("log_of_resource"),
        of_each_resource("metric_of_resource"),
        of_each("metric_sum", 1.0, 1.0),
        of_each("span_count", 1.0, 1.0),
        of_each_resource("span_of_resource"),
    ];
    assert_eq!(written, expected.concat());
    Ok(())
}
