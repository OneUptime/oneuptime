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
        .bind(last_minute() - Duration::minutes(10))
        .fetch_one(pool)
        .await
}

/// A time in the last whole minute, the one a new rule computes first.
fn last_minute() -> DateTime<Utc> {
    let minute = Utc::now().timestamp() / 60 * 60;
    DateTime::from_timestamp(minute, 0).unwrap_or_default() - Duration::seconds(30)
}

fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// `rows`, each a project, its columns and their values, in `table` in the last whole minute.
async fn stored(
    ch: &ClickHouseClient,
    table: &str,
    time_columns: &[&str],
    rows: &[(Uuid, Value)],
) -> TestResult {
    let at = clickhouse_time(last_minute());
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

/// What the rules of `project` wrote: each output's values.
async fn written(
    ch: &ClickHouseClient,
    project: Uuid,
    outputs: &str,
) -> Result<Vec<(String, f64)>, Box<dyn std::error::Error>> {
    let rows: Vec<Value> = ch
        .query_json_rows(&format!(
            "SELECT name, value FROM MetricItemV3 WHERE projectId = '{project}' AND startsWith(name, '{outputs}') ORDER BY name, value"
        ))
        .await?;
    Ok(rows
        .iter()
        .map(|row| {
            (
                row["name"].as_str().unwrap_or_default().to_string(),
                row["value"].as_f64().unwrap_or(f64::NAN),
            )
        })
        .collect())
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
    // A metric may be named with any character: each rule below reads the one it names.
    for (index, name) in QUOTED.iter().enumerate() {
        rows.push((
            own,
            json!({ "name": name, "value": 10.0 + index as f64, "attributes": { "host": name } }),
        ));
    }
    stored(&ch, "MetricItemV3", &["time"], &rows).await?;

    let source = |fields: Value| json!({ "sources": [fields], "expression": "A" });
    rule(
        &pool,
        "MetricRecordingRule",
        own,
        "out_plain",
        &source(json!({ "alias": "A", "metricName": "cpu", "aggregationType": "Sum" })),
    )
    .await?;
    for (index, name) in QUOTED.iter().enumerate() {
        rule(
            &pool,
            "MetricRecordingRule",
            own,
            &format!("out_name_{index}"),
            &source(json!({ "alias": "A", "metricName": name, "aggregationType": "Sum" })),
        )
        .await?;
        rule(
            &pool,
            "MetricRecordingRule",
            own,
            &format!("out_value_{index}"),
            &source(json!({
                "alias": "A", "metricName": "", "aggregationType": "Sum",
                "filterAttributeKey": "host", "filterAttributeValue": name,
            })),
        )
        .await?;
        // A key no attribute can have is left out of the query, as before.
        rule(
            &pool,
            "MetricRecordingRule",
            own,
            &format!("out_key_{index}"),
            &source(json!({
                "alias": "A", "metricName": "cpu", "aggregationType": "Sum",
                "filterAttributeKey": name, "filterAttributeValue": "a",
            })),
        )
        .await?;
    }

    run(&deps, METRIC_RULES).await?;

    let mut expected = Vec::new();
    for index in 0..QUOTED.len() {
        expected.push((format!("out_key_{index}"), 3.0));
    }
    for prefix in ["out_name", "out_value"] {
        for index in 0..QUOTED.len() {
            expected.push((format!("{prefix}_{index}"), 10.0 + index as f64));
        }
    }
    expected.push(("out_plain".to_string(), 3.0));
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(written(&ch, own, "out_").await?, expected);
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

    let log = |body: &str, severity: &str| {
        json!({
            "body": body, "severityText": severity, "primaryEntityId": body,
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
    stored(&ch, "LogItemV3", &["time"], &logs).await?;
    stored(&ch, "SpanItemV3", &["startTime", "endTime"], &spans).await?;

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
                { "alias": "B", "aggregationType": "ErrorCount", "spanNameRegex": "^pl.in$" },
            ],
            "expression": "A * 10 + B", "groupByAttribute": "user",
        }),
    )
    .await?;

    run(&deps, LOG_RULES).await?;
    run(&deps, TRACE_RULES).await?;

    // Each rule found the one record it names, never the others. A body is searched: the last
    // text is the start of two more.
    let logged = written(&ch, own, "log_").await?;
    assert_eq!(logged.len(), QUOTED.len() * 4 + 9, "{logged:?}");
    for (name, value) in &logged {
        let expected = match name.as_str() {
            "log_body_3" => 3.0,
            name if name.starts_with("log_ms_") => 5.0,
            _ => 1.0,
        };
        assert_eq!(*value, expected, "{name}");
    }
    let traced = written(&ch, own, "span_").await?;
    assert_eq!(traced.len(), QUOTED.len() * 3 + 1, "{traced:?}");
    for (name, value) in &traced {
        let expected = if name == "span_matching" { 21.0 } else { 1.0 };
        assert_eq!(*value, expected, "{name}");
    }
    assert!(all_computed(&pool, "LogRecordingRule").await?);
    assert!(all_computed(&pool, "TraceRecordingRule").await?);
    Ok(())
}
