//! A project's metrics in PromQL, on real ClickHouse and PostgreSQL servers
//! (`OU_TEST_CLICKHOUSE_URL`, `OU_TEST_PG_URL`; skipped without them unless
//! `OU_TEST_REQUIRE_SERVICES=1`): which of them a name, a pattern of names and a label find, and
//! what the metadata routes tell of them.

use crate::common::{
    ndjson, owner_headers, send_json, telemetry_row, url_encoded, HeaderCallers, MockClickHouse,
    TEST_SERVICE_ID, TEST_TENANT_ID, TIMED_OUT,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::promql_loki::{LabelMap, PromqlEvaluator, PromqlExpression, PromqlTimes};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// What the metrics with `job="web"` are of. The others are of [`TEST_SERVICE_ID`].
const WEB_SERVICE_ID: &str = "33333333-3333-4000-8000-000000000002";

/// What the project's catalogue says of its metrics: the name, what it is, its unit, and whether
/// it only goes up. It does not list `oneuptime.monitor.response.time`.
const CATALOGUE: [(&str, &str, &str, bool); 7] = [
    (
        "http.server.request.duration",
        "How long a request took",
        "s",
        false,
    ),
    ("http.requests", "Requests answered", "1", true),
    ("jvm_gc_memoryallocatedbytes", "", "By", true),
    ("rpc.latency", "", "ms", false),
    ("disk_seconds_bucket", "", "", true),
    (
        "oneuptime.incident.time-to-resolve",
        "Time to resolve",
        "seconds",
        false,
    ),
    (
        "queue.size",
        "Nothing was sent of it for long",
        "{item}",
        false,
    ),
];

/// The minute ten minutes ago, when every metric was last sent.
fn sent_at() -> Result<DateTime<Utc>, &'static str> {
    let minute = Utc::now().timestamp() / 60 - 10;
    DateTime::from_timestamp(minute * 60, 0).ok_or("a time")
}

/// The project's metric points, as ingest stores them.
fn points(at: DateTime<Utc>) -> Vec<Value> {
    let point = |name: &str, job: &str, point_type: &str, more: Value| {
        let mut row = telemetry_row(at, more);
        row["name"] = json!(name);
        row["metricPointType"] = json!(point_type);
        if job == "web" {
            row["primaryEntityId"] = json!(WEB_SERVICE_ID);
        }
        row["attributes"]["job"] = json!(job);
        row
    };
    vec![
        point(
            "http.server.request.duration",
            "api",
            "Histogram",
            json!({ "count": 10, "sum": 4.5, "bucketCounts": [2, 5, 3], "explicitBounds": [0.1, 0.5] }),
        ),
        point(
            "http.requests",
            "api",
            "Sum",
            json!({ "value": 123, "isMonotonic": true }),
        ),
        point(
            "http.requests",
            "web",
            "Sum",
            json!({ "value": 7, "isMonotonic": true }),
        ),
        // `jvm_gc_MemoryAllocatedBytes`, as its exporter wrote it.
        point(
            "jvm_gc_memoryallocatedbytes",
            "api",
            "Sum",
            json!({ "value": 512, "isMonotonic": true }),
        ),
        point(
            "rpc.latency",
            "web",
            "Summary",
            json!({ "count": 4, "sum": 120, "summaryQuantiles": [0.5, 0.99], "summaryValues": [20, 90] }),
        ),
        // A classic histogram, which Prometheus sends as its series.
        point(
            "disk_seconds_bucket",
            "api",
            "Sum",
            json!({ "value": 3, "isMonotonic": true, "attributes": { "le": "0.5" } }),
        ),
        point(
            "disk_seconds_bucket",
            "api",
            "Sum",
            json!({ "value": 4, "isMonotonic": true, "attributes": { "le": "+Inf" } }),
        ),
        point(
            "oneuptime.monitor.response.time",
            "probe",
            "Gauge",
            json!({ "value": 12 }),
        ),
    ]
}

/// How long incidents took to resolve: written again while they went on.
fn measurements(at: DateTime<Utc>) -> Vec<Value> {
    let measured = |id: &str, version: u32, at: DateTime<Utc>, value: u32, is_deleted: bool| {
        let row = json!({
            "name": "oneuptime.incident.time-to-resolve",
            "metricPointType": "Gauge",
            "primaryEntityId": TEST_TENANT_ID,
            "primaryEntityType": "Incident",
            "metricPointId": id,
            "value": value,
            "version": version,
            "isDeleted": is_deleted,
            "attributes": { "incidentSeverity": "high" },
        });
        telemetry_row(at, row)
    };
    vec![
        measured("1", 1, at, 60, false),
        measured("1", 2, at, 180, false),
        // Taken back, and moved to when it had really happened.
        measured("2", 1, at, 99, false),
        measured("2", 2, at, 99, true),
        measured("3", 1, at, 77, false),
        measured("3", 2, at - Duration::hours(3), 77, false),
    ]
}

/// Writes the project's catalogue.
async fn store_catalogue(pool: &PgPool) -> Result<(), sqlx::Error> {
    // The project and its owner are of no interest here.
    let mut connection = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    for (name, description, unit, is_monotonic) in CATALOGUE {
        sqlx::query(
            r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "description", "unit", "isMonotonic")
               VALUES (gen_random_uuid(), NOW(), NOW(), 1, $1::uuid, $2, $3, $4, $5)"#,
        )
        .bind(TEST_TENANT_ID)
        .bind(name)
        .bind(description)
        .bind(unit)
        .bind(is_monotonic)
        .execute(&mut *connection)
        .await?;
    }
    sqlx::query("RESET session_replication_role")
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// The metrics above in the test project, asked about the time they were sent.
struct Project {
    router: Router,
    /// What answers its Metrics monitors, where there is a catalogue.
    monitors: Option<PromqlEvaluator>,
    at: DateTime<Utc>,
}

/// A series in a line: its name, its other labels, and its value.
fn line_of(labels: &LabelMap, value: &str) -> String {
    let mut line = labels.get("__name__").cloned().unwrap_or_default();
    for (name, label) in labels.iter().filter(|(name, _)| *name != "__name__") {
        line.push_str(&format!(" {name}={label}"));
    }
    format!("{line} {value}")
}

/// A value the API writes, as this crate writes it.
fn number(written: &Value) -> Result<String, Box<dyn std::error::Error>> {
    let number: f64 = written.as_str().ok_or("a value in quotes")?.parse()?;
    Ok(number.to_string())
}

impl Project {
    /// Stores the metrics, and their catalogue if there is one to store it in.
    async fn of(
        clickhouse: ClickHouseClient,
        catalogue: Option<PgPool>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let at = sent_at()?;
        for (table, rows) in [
            ("MetricItemV3", points(at)),
            ("MutableMetricItem", measurements(at)),
        ] {
            clickhouse
                .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
                .await?;
        }
        let mut state = AnalyticsApiState::new(clickhouse.clone(), Arc::new(HeaderCallers));
        let mut monitors = None;
        if let Some(pool) = catalogue {
            store_catalogue(&pool).await?;
            monitors = Some(PromqlEvaluator::new(clickhouse, pool.clone()));
            state = state.with_pg_pool(pool);
        }
        Ok(Self {
            router: analytics_router(Arc::new(state)),
            monitors,
            at,
        })
    }

    async fn ask(
        &self,
        query: &str,
        more: &[(&str, &str)],
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let headers = [&owner_headers()[..], more].concat();
        let (status, answer) = send_json(
            &self.router,
            Method::POST,
            "/prometheus/api/v1/query",
            &headers,
            Some(json!({ "query": query, "time": self.at.timestamp() })),
        )
        .await?;
        Ok((status, serde_json::from_str(&answer)?))
    }

    /// What a route tells of the metrics: the data of its answer, or the refusal.
    async fn told(
        &self,
        route: &str,
        parameters: &[(&str, &str)],
        more: &[(&str, &str)],
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let query: Vec<String> = parameters
            .iter()
            .map(|(name, value)| format!("{name}={}", url_encoded(value)))
            .collect();
        let (status, answer) = send_json(
            &self.router,
            Method::GET,
            &format!("/prometheus/api/v1/{route}?{}", query.join("&")),
            &[&owner_headers()[..], more].concat(),
            None,
        )
        .await?;
        let mut answer: Value = serde_json::from_str(&answer)?;
        let (told, succeeded) = if status == StatusCode::OK {
            ("data", json!("success"))
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route}: {answer}");
            ("error", json!("error"))
        };
        assert_eq!(answer["status"], succeeded, "{route}: {answer}");
        Ok(answer[told].take())
    }

    /// The series a query finds, a line for each: its name, its other labels, and its value. A
    /// monitor that is checked at that time finds the same.
    async fn series(
        &self,
        query: &str,
        headers: &[(&str, &str)],
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let (status, answer) = self.ask(query, headers).await?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
        let mut lines = Vec::new();
        for series in answer["data"]["result"].as_array().into_iter().flatten() {
            let labels: LabelMap = serde_json::from_value(series["metric"].clone())?;
            lines.push(line_of(&labels, &number(&series["value"][1])?));
        }
        lines.sort_unstable();
        if let Some(monitors) = self.monitors.as_ref().filter(|_| headers.is_empty()) {
            let judged = series_of_a_monitor(monitors, query, self.at, self.at).await?;
            assert_eq!(judged, lines, "{query}, judged by a monitor");
        }
        Ok(lines)
    }
}

/// What a monitor is judged by when its expression is evaluated at each minute from `start` to
/// `end`: a line for each value of each series.
async fn series_of_a_monitor(
    monitors: &PromqlEvaluator,
    query: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let expression = query.parse::<PromqlExpression>();
    let expression = expression.map_err(|problem| format!("{query}: {problem:?}"))?;
    let times = PromqlTimes {
        start_ms: start.timestamp_millis(),
        end_ms: end.timestamp_millis(),
        step_ms: 60_000,
    };
    let project_id = TEST_TENANT_ID.parse()?;
    let answer = monitors
        .evaluate(project_id, &[], &expression, times)
        .await?;
    let mut lines: Vec<String> = answer
        .series
        .iter()
        .flat_map(|series| {
            let written = |value: f64| line_of(&series.labels, &value.to_string());
            series
                .samples
                .iter()
                .map(move |sample| written(sample.value))
        })
        .collect();
    lines.sort_unstable();
    Ok(lines)
}

/// The histogram's series, under the name its unit is part of.
const DURATION: [&str; 5] = [
    "http_server_request_duration_seconds_bucket job=api le=+Inf 10",
    "http_server_request_duration_seconds_bucket job=api le=0.1 2",
    "http_server_request_duration_seconds_bucket job=api le=0.5 7",
    "http_server_request_duration_seconds_count job=api 10",
    "http_server_request_duration_seconds_sum job=api 4.5",
];

/// Names, patterns of names and `le`, each as Prometheus reads them (#16850).
#[tokio::test]
async fn a_name_a_pattern_and_a_label_find_the_metrics_prometheus_would() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, Some(pool)).await?;
    let web = [
        "http_requests_total job=web 7",
        "rpc_latency_milliseconds job=web quantile=0.5 20",
        "rpc_latency_milliseconds job=web quantile=0.99 90",
        "rpc_latency_milliseconds_count job=web 4",
        "rpc_latency_milliseconds_sum job=web 120",
    ];

    for (query, found) in [
        // Ingest stores names in lower case.
        (
            "jvm_gc_MemoryAllocatedBytes",
            &["jvm_gc_MemoryAllocatedBytes job=api 512"][..],
        ),
        (
            r#"{__name__="HTTP_Requests_total", job="api"}"#,
            &["HTTP_Requests_total job=api 123"],
        ),
        (
            r#"{__name__=~"jvm_gc_.+"}"#,
            &["jvm_gc_memoryallocatedbytes job=api 512"],
        ),
        // Written out, a name finds its metric with the unit and without, but not in another.
        (
            "http_server_request_duration_seconds_count",
            &["http_server_request_duration_seconds_count job=api 10"],
        ),
        (
            "http_server_request_duration_count",
            &["http_server_request_duration_count job=api 10"],
        ),
        ("http_server_request_duration_milliseconds_count", &[]),
        ("http_server_request_duration_seconds", &[]),
        // A pattern finds each series once, by the name it has in Prometheus.
        (
            r#"{__name__=~"http_.+", job="api"}"#,
            &[
                "http_requests_total job=api 123",
                DURATION[0],
                DURATION[1],
                DURATION[2],
                DURATION[3],
                DURATION[4],
            ],
        ),
        (r#"{__name__=~"http_requests"}"#, &[]),
        (r#"{__name__=~"requests"}"#, &[]),
        (
            r#"{__name__=~"http_requests.*", __name__!="http_requests_total"}"#,
            &[],
        ),
        (r#"{job="web"}"#, &web),
        (
            r#"{__name__!~"http_.+|disk_.+", job="api"}"#,
            &["jvm_gc_memoryallocatedbytes job=api 512"],
        ),
        // An incident's measurement as it was last written, and neither the one taken back nor
        // the one moved to another time.
        (
            r#"{__name__=~"oneuptime_incident_.+"}"#,
            &["oneuptime_incident_time_to_resolve_seconds incidentSeverity=high 180"],
        ),
        (
            r#"oneuptime_incident_time_to_resolve_seconds{incidentSeverity!="low"}"#,
            &["oneuptime_incident_time_to_resolve_seconds incidentSeverity=high 180"],
        ),
        (
            r#"oneuptime_incident_time_to_resolve{incidentSeverity="low"}"#,
            &[],
        ),
        // One that the catalogue does not list, in a unit nobody knows.
        (
            r#"{__name__=~"oneuptime_monitor_.+"}"#,
            &["oneuptime_monitor_response_time job=probe 12"],
        ),
        (
            "oneuptime_monitor_response_time",
            &["oneuptime_monitor_response_time job=probe 12"],
        ),
        (
            "oneuptime_monitor_response_time_milliseconds",
            &["oneuptime_monitor_response_time_milliseconds job=probe 12"],
        ),
        // A histogram's buckets are no attribute of its points, a classic one's are.
        (
            r#"{__name__=~".+_bucket", le="0.5"}"#,
            &["disk_seconds_bucket job=api le=0.5 3", DURATION[2]],
        ),
        (
            r#"{le="0.5"}"#,
            &["disk_seconds_bucket job=api le=0.5 3", DURATION[2]],
        ),
        (
            r#"{__name__="http_server_request_duration_seconds_bucket", le=~"0.+"}"#,
            &DURATION[1..3],
        ),
        (
            r#"http_server_request_duration_seconds_bucket{le!~"0.+"}"#,
            &DURATION[..1],
        ),
        (
            r#"disk_seconds_bucket{le!="0.5"}"#,
            &["disk_seconds_bucket job=api le=+Inf 4"],
        ),
        (
            r#"{__name__=~"rpc_.+", quantile=~".+9"}"#,
            &["rpc_latency_milliseconds job=web quantile=0.99 90"],
        ),
        // Only a bucket has `le`.
        (
            r#"{__name__=~"http_.+", job="api", le=""}"#,
            &["http_requests_total job=api 123", DURATION[3], DURATION[4]],
        ),
    ] {
        assert_eq!(project.series(query, &[]).await?, found, "{query}");
    }

    // Whatever the pattern, a caller reads the services theirs to read.
    let everything = r#"{__name__=~".+"}"#;
    assert_eq!(
        project
            .series(everything, &[("x-ou-readable-ids", WEB_SERVICE_ID)])
            .await?,
        web
    );
    let but_for = project
        .series(everything, &[("x-ou-blocked-ids", TEST_SERVICE_ID)])
        .await?;
    assert!(
        web.iter()
            .all(|line| but_for.iter().any(|found| found == line))
            && but_for.iter().all(|line| !line.contains("job=api")),
        "{but_for:?}"
    );

    // What selects nothing in particular, or is no selector, is refused as Prometheus refuses it.
    let of_everything = "A selector needs a metric name or a label matcher that does not match an \
                         empty value, such as {job=\"api\"}.";
    for (query, refusal) in [
        ("{}", of_everything),
        (r#"{job=""}"#, of_everything),
        (r#"{__name__=~".*"}"#, of_everything),
        (r#"sum(rate({job!="web"}[5m]))"#, of_everything),
        (
            r#"up{__name__="down"}"#,
            "The metric name is written twice: \"up\" and \"down\". Keep one.",
        ),
        (
            r#"{__name__=~"http_("}"#,
            "\"http_(\" is not a regular expression the label \"__name__\" can be matched with: \
             a \"(\" in it is not closed.",
        ),
    ] {
        let (status, answer) = project.ask(query, &[]).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{query}: {answer}");
        assert_eq!(
            (&answer["errorType"], &answer["error"]),
            (&json!("bad_data"), &json!(refusal)),
            "{query}"
        );
    }
    Ok(())
}

/// What a comparison finds is the metric still, under its name; what is worked out is none. And a
/// query that is a text is answered with it (#17091).
#[tokio::test]
async fn a_comparison_keeps_the_name_of_the_metric() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, Some(pool)).await?;
    for (query, found) in [
        (
            "http_requests_total > 100",
            &["http_requests_total job=api 123"][..],
        ),
        (
            "http_requests_total < on (job) http_server_request_duration_seconds_count * 100",
            &[" job=api 123"],
        ),
        (
            "http_requests_total > bool 100",
            &[" job=api 1", " job=web 0"],
        ),
        ("http_requests_total + 1", &[" job=api 124", " job=web 8"]),
        // The sum has no `job` to compare.
        (
            "http_requests_total / ignoring (team) group_left sum(http_requests_total)",
            &[],
        ),
        (
            "http_requests_total / ignoring (job) group_left sum(http_requests_total) * 130",
            &[" job=api 123", " job=web 7"],
        ),
    ] {
        assert_eq!(project.series(query, &[]).await?, found, "{query}");
    }

    let (status, answer) = project.ask(r#""a text""#, &[]).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let at = project.at.timestamp() as f64;
    assert_eq!(
        answer["data"],
        json!({ "resultType": "string", "result": [at, "a text"] })
    );
    Ok(())
}

/// A monitor is judged by what the API answers for its expression, at each step of a while: the
/// PromQL page draws the same for it (#16925).
#[tokio::test]
async fn a_monitor_is_judged_by_what_the_api_answers() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, Some(pool)).await?;
    let monitors = project.monitors.as_ref().ok_or("a catalogue")?;
    let (start, end) = (
        project.at - Duration::minutes(2),
        project.at + Duration::minutes(7),
    );
    for query in [
        "http_requests_total",
        "http_requests_total > 100",
        "http_requests_total >= bool 100",
        "-http_requests_total",
        "sum(http_requests_total)",
        "sum by (job) (http_requests_total) / on () group_left () sum(http_requests_total) * 100",
        "avg without (job) (http_requests_total)",
        "topk(1, http_requests_total)",
        "count_values(\"times\", http_requests_total)",
        "clamp_max(http_requests_total, 50)",
        "count_over_time(http_requests_total[5m])",
        "max_over_time(http_requests_total[5m:1m] offset 1m)",
        "histogram_quantile(0.9, http_server_request_duration_seconds_bucket)",
        "rpc_latency_milliseconds{quantile=\"0.99\"} or http_requests_total",
        "http_requests_total unless on (job) rpc_latency_milliseconds_count",
        "absent(no_such_metric{job=\"api\"})",
        "label_replace(http_requests_total, \"team\", \"$1\", \"job\", \"(.).*\")",
        "http_requests_total / 0",
        "scalar(sum(http_requests_total)) + 1",
        "vector(time())",
        "1 + 1",
    ] {
        let parameters = [
            ("query", query),
            ("start", &start.timestamp().to_string()),
            ("end", &end.timestamp().to_string()),
            ("step", "60"),
        ];
        let answer = project.told("query_range", &parameters, &[]).await?;
        let mut drawn = Vec::new();
        for series in answer["result"].as_array().into_iter().flatten() {
            let labels: LabelMap = serde_json::from_value(series["metric"].clone())?;
            for value in series["values"].as_array().into_iter().flatten() {
                drawn.push(line_of(&labels, &number(&value[1])?));
            }
        }
        drawn.sort_unstable();
        assert!(!drawn.is_empty(), "{query}: {answer}");
        let judged = series_of_a_monitor(monitors, query, start, end).await?;
        assert_eq!(judged, drawn, "{query}");
    }
    Ok(())
}

/// `timestamp()` answers when the last sample was taken: an alert says that a metric got old.
#[tokio::test]
async fn a_metric_that_got_old_is_found_by_the_time_of_its_last_sample() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, Some(pool)).await?;
    let monitors = project.monitors.as_ref().ok_or("a catalogue")?;
    let query = "time() - timestamp(http_requests_total) > 120";
    for (seconds, found) in [(120, &[][..]), (180, &[" job=api 180", " job=web 180"])] {
        let at = project.at + Duration::seconds(seconds);
        let judged = series_of_a_monitor(monitors, query, at, at).await?;
        assert_eq!(judged, found, "{seconds} seconds later");
        let time = at.timestamp().to_string();
        let parameters = [("query", query), ("time", time.as_str())];
        let answer = project.told("query", &parameters, &[]).await?;
        let series = answer["result"].as_array().map(Vec::len);
        assert_eq!(series, Some(found.len()), "{answer}");
    }
    Ok(())
}

/// Dashboards read PromQL where there is no catalogue: every name is found by its points.
#[tokio::test]
async fn a_name_finds_its_metric_where_no_catalogue_lists_it() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, None).await?;
    for (query, found) in [
        (
            r#"http_server_request_duration_seconds_bucket{le="0.5"}"#,
            &["http_server_request_duration_seconds_bucket job=api le=0.5 7"][..],
        ),
        (
            "oneuptime_incident_time_to_resolve_seconds",
            &["oneuptime_incident_time_to_resolve_seconds incidentSeverity=high 180"],
        ),
        (
            "rpc_latency_milliseconds_sum",
            &["rpc_latency_milliseconds_sum job=web 120"],
        ),
        (
            "http_requests_total{job=\"web\"}",
            &["http_requests_total job=web 7"],
        ),
        ("http_responses_total", &[]),
        // Their points do not say what they are in.
        (
            r#"{__name__=~"http_.+(total|_count)"}"#,
            &[
                "http_requests_total job=api 123",
                "http_requests_total job=web 7",
                "http_server_request_duration_count job=api 10",
            ],
        ),
    ] {
        assert_eq!(project.series(query, &[]).await?, found, "{query}");
    }
    Ok(())
}

/// A project's metrics can be more than one parameter of a query may name, whether they are left
/// out where others are looked for, or read.
#[tokio::test]
async fn a_pattern_finds_metrics_among_thousands() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let mut transaction = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *transaction)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name")
           SELECT gen_random_uuid(), NOW(), NOW(), 1, $1::uuid, 'http.messages.waiting.in.queue.' || number
           FROM generate_series(1, 5000) AS number"#,
    )
    .bind(TEST_TENANT_ID)
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;
    let project = Project::of(clickhouse, Some(pool)).await?;
    for (pattern, found) in [
        (
            r#"{__name__=~"oneuptime_monitor_.+"}"#,
            "oneuptime_monitor_response_time job=probe 12",
        ),
        (
            r#"{__name__=~"http_.+", job="web"}"#,
            "http_requests_total job=web 7",
        ),
    ] {
        assert_eq!(project.series(pattern, &[]).await?, [found], "{pattern}");
    }
    Ok(())
}

/// Which other metrics have points is worth a look, not a failure: where that takes too long,
/// those of the catalogue are read and described all the same.
#[tokio::test]
async fn the_catalogues_metrics_are_read_where_finding_others_takes_too_long() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    store_catalogue(&pool).await?;
    let mock = MockClickHouse::start(|request| {
        if request.contains("AS pointType") {
            return (408, TIMED_OUT.to_string());
        }
        let point = json!({
            "name": "http.requests", "metricPointType": "Sum", "value": 7,
            "attributes": { "job": "web" },
        });
        (200, ndjson(&[point]))
    })
    .await?;
    let at = sent_at()?;
    let state = (*mock.state()?).clone().with_pg_pool(pool);
    let project = Project {
        router: analytics_router(Arc::new(state)),
        monitors: None,
        at,
    };
    let pattern = r#"{__name__=~"http_.+"}"#;
    assert_eq!(
        project.series(pattern, &[]).await?,
        ["http_requests_total job=web 7"]
    );
    assert_eq!(
        project.series("no_such_metric", &[]).await?,
        Vec::<String>::new()
    );
    let name = [("metric", "http_requests_total")];
    assert_eq!(
        project.told("metadata", &name, &[]).await?,
        json!({
            "http_requests_total": [
                { "type": "counter", "help": "Requests answered", "unit": "" }
            ],
        })
    );
    // Without a catalogue nobody knows which metrics there are, and that is said.
    let router = mock.router()?;
    let project = Project {
        router,
        monitors: None,
        at,
    };
    let (status, answer) = project.ask(pattern, &[]).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert_eq!(answer["errorType"], json!("timeout"));
    Ok(())
}

/// The catalogue is in PostgreSQL: while that is busy, a query ends in time, and says why.
#[tokio::test]
async fn a_catalogue_that_is_not_read_in_time_is_a_time_out() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut busy = pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "MetricType" IN ACCESS EXCLUSIVE MODE"#)
        .execute(&mut *busy)
        .await?;
    let hurried = (*pool.connect_options()).clone();
    let hurried = PgPool::connect_lazy_with(hurried.options([("statement_timeout", "200ms")]));
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let state = (*mock.state()?).clone().with_pg_pool(hurried);
    let project = Project {
        router: analytics_router(Arc::new(state)),
        monitors: None,
        at: sent_at()?,
    };
    let (status, answer) = project.ask("http_requests_total", &[]).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    let expected = json!({
        "status": "error",
        "errorType": "timeout",
        "error": "Reading the list of this project's metrics took too long. Try again in a minute.",
    });
    assert_eq!(answer, expected);
    Ok(())
}

/// What each metric is, under the name its series start with (#16851).
#[tokio::test]
async fn a_metric_is_described_under_its_prometheus_name() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, Some(pool)).await?;
    let described =
        |kind: &str, help: &str, unit: &str| json!([{ "type": kind, "help": help, "unit": unit }]);
    let duration = described("histogram", "How long a request took", "seconds");
    for (parameters, headers, metadata) in [
        (
            vec![],
            vec![],
            json!({
                "disk_seconds_bucket": described("counter", "", ""),
                "http_requests_total": described("counter", "Requests answered", ""),
                "http_server_request_duration_seconds": duration.clone(),
                "jvm_gc_memoryallocatedbytes": described("counter", "", "bytes"),
                "oneuptime_incident_time_to_resolve_seconds":
                    described("gauge", "Time to resolve", "seconds"),
                "oneuptime_monitor_response_time": described("gauge", "", ""),
                // Listed, and nothing was sent of it: nobody knows what it is.
                "queue_size": described("unknown", "Nothing was sent of it for long", ""),
                "rpc_latency_milliseconds": described("summary", "", "milliseconds"),
            }),
        ),
        (
            vec![("metric", "http_server_request_duration_seconds")],
            vec![],
            json!({ "http_server_request_duration_seconds": duration }),
        ),
        // Neither the name it is stored under nor one of its series' names it.
        (
            vec![("metric", "http.server.request.duration")],
            vec![],
            json!({}),
        ),
        (
            vec![("metric", "http_server_request_duration_seconds_bucket")],
            vec![],
            json!({}),
        ),
        (
            vec![("limit", "1")],
            vec![],
            json!({ "disk_seconds_bucket": described("counter", "", "") }),
        ),
        // What the catalogue holds of the services that are not theirs is not told.
        (
            vec![],
            vec![("x-ou-readable-ids", WEB_SERVICE_ID)],
            json!({
                "http_requests_total": described("counter", "", ""),
                "rpc_latency_milliseconds": described("summary", "", "milliseconds"),
            }),
        ),
    ] {
        assert_eq!(
            project.told("metadata", &parameters, &headers).await?,
            metadata,
            "{parameters:?} {headers:?}"
        );
    }
    Ok(())
}

/// The label names, the values and the series of all metrics, and of those `match[]` selects
/// (#16851).
#[tokio::test]
async fn labels_and_their_values_are_those_of_the_series_asked_about() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, Some(pool)).await?;
    let sent = project.at.timestamp();
    let (before, after) = ((sent - 600).to_string(), (sent + 60).to_string());
    let (before, after) = (before.as_str(), after.as_str());
    // The names of labels are read of whole hours.
    let hours_before = (sent - 7200).to_string();
    let hours_before = hours_before.as_str();
    let names = "label/__name__/values";
    let histogram = "http_server_request_duration_seconds_bucket";

    for (route, parameters, told) in [
        (
            "labels",
            vec![],
            json!([
                "__name__",
                "incidentSeverity",
                "instance",
                "job",
                "le",
                "quantile"
            ]),
        ),
        // Before any of them was sent: the labels every metric can have.
        (
            "labels",
            vec![("start", hours_before), ("end", hours_before)],
            json!(["__name__", "instance", "job", "le", "quantile"]),
        ),
        (
            "labels",
            vec![("match[]", histogram)],
            json!(["__name__", "job", "le"]),
        ),
        (
            "labels",
            vec![("match[]", "rpc_latency_milliseconds")],
            json!(["__name__", "job", "quantile"]),
        ),
        (
            "labels",
            vec![("match[]", "rpc_latency_milliseconds_count")],
            json!(["__name__", "job"]),
        ),
        // Of an incident's measurement, and of two selectors.
        (
            "labels",
            vec![
                ("match[]", "oneuptime_incident_time_to_resolve_seconds"),
                ("match[]", "http_requests_total"),
            ],
            json!(["__name__", "incidentSeverity", "job"]),
        ),
        ("labels", vec![("match[]", "no_such_metric")], json!([])),
        (
            "labels",
            vec![
                ("match[]", histogram),
                ("start", hours_before),
                ("end", hours_before),
            ],
            json!([]),
        ),
        // A histogram's bounds and a summary's quantiles are values of labels too, though no
        // attribute holds them. A classic histogram's `le` is an attribute.
        ("label/le/values", vec![], json!(["+Inf", "0.5"])),
        (
            "label/le/values",
            vec![("match[]", histogram), ("start", before), ("end", after)],
            json!(["+Inf", "0.1", "0.5"]),
        ),
        (
            "label/le/values",
            vec![("match[]", r#"{__name__=~".+_bucket", le!="+Inf"}"#)],
            json!(["0.1", "0.5"]),
        ),
        (
            "label/quantile/values",
            vec![("match[]", "rpc_latency_milliseconds")],
            json!(["0.5", "0.99"]),
        ),
        ("label/incidentSeverity/values", vec![], json!(["high"])),
        (
            "label/incidentSeverity/values",
            vec![("match[]", "{__name__=~\"oneuptime_.+\"}")],
            json!(["high"]),
        ),
        ("label/job/values", vec![], json!(["api", "probe", "web"])),
        (
            "label/job/values",
            vec![("match[]", "http_requests_total")],
            json!(["api", "web"]),
        ),
        (
            "label/job/values",
            vec![
                ("match[]", "{le=\"0.1\"}"),
                ("match[]", "{quantile=\"0.5\"}"),
            ],
            json!(["api", "web"]),
        ),
        (
            "label/job/values",
            vec![("limit", "2")],
            json!(["api", "probe"]),
        ),
        ("label/no_such_label/values", vec![], json!([])),
        (
            names,
            vec![],
            json!([
                "disk_seconds_bucket",
                "http_requests_total",
                "http_server_request_duration_seconds_bucket",
                "http_server_request_duration_seconds_count",
                "http_server_request_duration_seconds_sum",
                "jvm_gc_memoryallocatedbytes",
                "oneuptime_incident_time_to_resolve_seconds",
                "oneuptime_monitor_response_time",
                "queue_size",
                "rpc_latency_milliseconds",
                "rpc_latency_milliseconds_count",
                "rpc_latency_milliseconds_sum"
            ]),
        ),
        (
            names,
            vec![("match[]", r#"{job="web"}"#)],
            json!([
                "http_requests_total",
                "rpc_latency_milliseconds",
                "rpc_latency_milliseconds_count",
                "rpc_latency_milliseconds_sum"
            ]),
        ),
        // How Grafana looks for a metric.
        (
            names,
            vec![("match[]", r#"{__name__=~".*resolve.*"}"#)],
            json!(["oneuptime_incident_time_to_resolve_seconds"]),
        ),
        (
            "series",
            vec![
                ("match[]", "http_server_request_duration_seconds_sum"),
                ("match[]", r#"{__name__=~".+_bucket", le="0.5"}"#),
            ],
            json!([
                { "__name__": "disk_seconds_bucket", "job": "api", "le": "0.5" },
                { "__name__": histogram, "job": "api", "le": "0.5" },
                { "__name__": "http_server_request_duration_seconds_sum", "job": "api" },
            ]),
        ),
        // What is asked wrongly is refused in Prometheus' terms.
        (
            "series",
            vec![],
            json!("Send at least one match[] selector, such as match[]=up{job=\"api\"}."),
        ),
        (
            "labels",
            vec![("match[]", "rate(up[5m])")],
            json!(
                "match[] takes series selectors, such as up{job=\"api\"}, and \"rate(up[5m])\" \
                 is not one."
            ),
        ),
        (
            "label/job/values",
            vec![("match[]", r#"{job=~".*"}"#)],
            json!(
                "A selector needs a metric name or a label matcher that does not match an empty \
                 value, such as {job=\"api\"}."
            ),
        ),
        (
            "labels",
            vec![("start", after), ("end", before)],
            json!("The start parameter is after the end parameter."),
        ),
        (
            "label/job/values",
            vec![("limit", "few")],
            json!("The limit parameter must be a whole number."),
        ),
    ] {
        assert_eq!(
            project.told(route, &parameters, &[]).await?,
            told,
            "{route} {parameters:?}"
        );
    }

    // Of the services theirs to read, and of no others.
    let readable = [("x-ou-readable-ids", WEB_SERVICE_ID)];
    for (route, parameters, told) in [
        (
            "labels",
            vec![],
            json!(["__name__", "instance", "job", "le", "quantile"]),
        ),
        ("label/job/values", vec![], json!(["web"])),
        ("label/incidentSeverity/values", vec![], json!([])),
        (
            names,
            vec![],
            json!([
                "http_requests_total",
                "rpc_latency_milliseconds",
                "rpc_latency_milliseconds_count",
                "rpc_latency_milliseconds_sum"
            ]),
        ),
        (
            names,
            vec![("match[]", r#"{__name__=~"http_.+"}"#)],
            json!(["http_requests_total"]),
        ),
        (
            "series",
            vec![("match[]", "http_requests_total")],
            json!([{ "__name__": "http_requests_total", "job": "web" }]),
        ),
        ("label/le/values", vec![("match[]", histogram)], json!([])),
    ] {
        assert_eq!(
            project.told(route, &parameters, &readable).await?,
            told,
            "{route} {parameters:?} of one service"
        );
    }
    Ok(())
}
