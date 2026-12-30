//! Why a PromQL query answered nothing (#22007), on real ClickHouse and PostgreSQL servers
//! (`OU_TEST_CLICKHOUSE_URL`, `OU_TEST_PG_URL`; skipped without them unless
//! `OU_TEST_REQUIRE_SERVICES=1`), and what asking costs.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_SERVICE_ID, TEST_TENANT_ID, TIMED_OUT,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PATH: &str = "/telemetry/metrics/explain-empty-query";

/// The service that declines payments. The other metrics are of the shop, [`TEST_SERVICE_ID`].
const BANK_ID: &str = "33333333-3333-4000-8000-000000000002";

/// The metrics the project's catalogue lists: the name, its unit, and whether it only goes up.
/// It lists neither `nightly.backup`, `cache.evictions` nor `oneuptime.monitor.response.time`.
const CATALOGUE: [(&str, &str, bool); 5] = [
    ("http.requests", "1", true),
    ("http.server.request.duration", "s", false),
    // Nothing was ever sent of it.
    ("queue.size", "{item}", false),
    ("payments.declined", "", true),
    ("oneuptime.incident.time-to-resolve", "seconds", false),
];

/// The minute ten minutes ago, when every metric was last sent.
fn sent_at() -> Result<DateTime<Utc>, &'static str> {
    let minute = Utc::now().timestamp() / 60 - 10;
    DateTime::from_timestamp(minute * 60, 0).ok_or("a time")
}

/// The project's metric points, as ingest stores them: those of the shop's requests each minute,
/// as OpenTelemetry sends them unless it is told otherwise.
fn points(at: DateTime<Utc>) -> Vec<Value> {
    let point = |at: DateTime<Utc>, name: &str, point_type: &str, more: Value| {
        let mut row = telemetry_row(at, more);
        row["name"] = json!(name);
        row["metricPointType"] = json!(point_type);
        row["aggregationTemporality"] = json!("Cumulative");
        row
    };
    let mut points = Vec::new();
    for minute in 0..75 {
        let at = at - Duration::minutes(minute);
        let value = 1_000 - minute;
        // Whoever pays is refused.
        for (route, status) in [("/cart", "200"), ("/pay", "402")] {
            let more = json!({
                "value": value, "isMonotonic": true,
                "attributes": {
                    "http.route": route, "http.status_code": status,
                    "resource.service.name": "shop",
                },
            });
            points.push(point(at, "http.requests", "Sum", more));
        }
        let more = json!({
            "count": 3 * value, "sum": value, "bucketCounts": [value, value, value],
            "explicitBounds": [0.1, 0.5], "attributes": { "http.route": "/cart" },
        });
        points.push(point(at, "http.server.request.duration", "Histogram", more));
    }
    let gauge = |at: DateTime<Utc>, name: &str| {
        let more = json!({ "value": 12, "attributes": { "host": "web-1" } });
        point(at, name, "Gauge", more)
    };
    points.push(gauge(at, "oneuptime.monitor.response.time"));
    points.push(gauge(at - Duration::minutes(40), "cache.evictions"));
    points.push(gauge(at - Duration::hours(5), "nightly.backup"));
    for (name, value) in [("payments.declined", 5), ("http.requests", 9)] {
        let more = json!({
            "value": value, "isMonotonic": true, "primaryEntityId": BANK_ID,
            "attributes": { "customer": "acme" },
        });
        points.push(point(at, name, "Sum", more));
    }
    points
}

/// How long an incident took to resolve.
fn measurement(at: DateTime<Utc>) -> Value {
    let row = json!({
        "name": "oneuptime.incident.time-to-resolve", "metricPointType": "Gauge",
        "primaryEntityId": TEST_TENANT_ID, "primaryEntityType": "Incident", "metricPointId": "1",
        "value": 180, "version": 1, "isDeleted": false,
        "attributes": { "incidentSeverity": "high" },
    });
    telemetry_row(at, row)
}

async fn store_catalogue(pool: &PgPool) -> Result<(), sqlx::Error> {
    // The project and its owner are of no interest here.
    let mut connection = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *connection)
        .await?;
    for (name, unit, is_monotonic) in CATALOGUE {
        sqlx::query(
            r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "description", "unit", "isMonotonic")
               VALUES (gen_random_uuid(), NOW(), NOW(), 1, $1::uuid, $2, '', $3, $4)"#,
        )
        .bind(TEST_TENANT_ID)
        .bind(name)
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

/// A project with the metrics above, asked about the hour before they were last sent.
struct Project {
    router: Router,
    end: DateTime<Utc>,
}

impl Project {
    async fn of(
        clickhouse: ClickHouseClient,
        pool: PgPool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let end = sent_at()?;
        for (table, rows) in [
            ("MetricItemV3", points(end)),
            ("MutableMetricItem", vec![measurement(end)]),
        ] {
            clickhouse
                .insert_json_each_row_bytes(table, ndjson(&rows).as_bytes())
                .await?;
        }
        store_catalogue(&pool).await?;
        let state = AnalyticsApiState::new(clickhouse, Arc::new(HeaderCallers)).with_pg_pool(pool);
        Ok(Self {
            router: analytics_router(Arc::new(state)),
            end,
        })
    }

    fn start(&self) -> DateTime<Utc> {
        self.end - Duration::hours(1)
    }

    /// Whether `query` answers something, worked out over the hour as a chart is, or at its end
    /// as a table.
    async fn answers(
        &self,
        query: &str,
        is_instant: bool,
        more: &[(&str, &str)],
    ) -> Result<bool, Box<dyn std::error::Error>> {
        let (start, end) = (self.start().timestamp(), self.end.timestamp());
        let (route, body) = if is_instant {
            ("query", json!({ "query": query, "time": end }))
        } else {
            let times = json!({ "query": query, "start": start, "end": end, "step": "15s" });
            ("query_range", times)
        };
        let path = format!("/prometheus/api/v1/{route}");
        let headers = [&owner_headers()[..], more].concat();
        let (status, answer) =
            send_json(&self.router, Method::POST, &path, &headers, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
        let answer: Value = serde_json::from_str(&answer)?;
        let series = answer["data"]["result"].as_array().ok_or("a list")?;
        Ok(!series.is_empty())
    }

    /// The reasons that are told why `query` answers nothing, which it must do.
    async fn reasons(
        &self,
        query: &str,
        is_instant: bool,
        more: &[(&str, &str)],
    ) -> Result<Value, Box<dyn std::error::Error>> {
        assert!(
            !self.answers(query, is_instant, more).await?,
            "{query} answers something"
        );
        self.told(query, is_instant, more).await
    }

    /// What is told of `query`, whatever it answers.
    async fn told(
        &self,
        query: &str,
        is_instant: bool,
        more: &[(&str, &str)],
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let mut body = json!({
            "query": query, "startTime": self.start(), "endTime": self.end, "stepInSeconds": 15,
        });
        if is_instant {
            body["isInstant"] = json!(true);
        }
        let headers = [&owner_headers()[..], more].concat();
        let (status, answer) =
            send_json(&self.router, Method::POST, PATH, &headers, Some(body)).await?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
        let mut answer: Value = serde_json::from_str(&answer)?;
        Ok(answer["reasons"].take())
    }
}

fn unknown(metric: &str, suggestions: &[&str]) -> Value {
    json!({ "kind": "UnknownMetric", "metric": metric, "suggestions": suggestions })
}

fn no_data(metric: &str) -> Value {
    json!({ "kind": "NoData", "metric": metric })
}

fn missing(metric: &str, missing: &[&str], labels: &[&str]) -> Value {
    json!({
        "kind": "MissingLabels", "metric": metric, "missing": missing, "labels": labels,
        "moreLabels": 0,
    })
}

fn no_match(metric: &str, matchers: &[&str]) -> Value {
    json!({ "kind": "NoMatch", "metric": metric, "matchers": matchers })
}

fn short_range(range: &str) -> Value {
    json!({
        "kind": "ShortRange", "metric": "http_requests_total", "function": "rate",
        "range": range, "enough": "5m",
    })
}

/// Every reason there is, each of a query that Prometheus answers with an empty list.
#[tokio::test]
async fn an_empty_answer_is_told_the_reason_for() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, pool).await?;
    let duration = [
        "http_server_request_duration_seconds_bucket",
        "http_server_request_duration_seconds_count",
        "http_server_request_duration_seconds_sum",
    ];
    let labels_of_requests = |closest: &'static str| {
        let others = [
            "customer",
            "http_route",
            "http_status_code",
            "job",
            "resource_service_name",
        ];
        let others = others.into_iter().filter(|label| *label != closest);
        [closest].into_iter().chain(others).collect::<Vec<&str>>()
    };

    for (query, reasons) in [
        // No metric has the name. Those like it are told as a query has to be written with them.
        (
            "http_request_total",
            vec![unknown(
                "http_request_total",
                &["http_requests_total", duration[0]],
            )],
        ),
        (
            "sum(rate(http_server_request_duration_count[5m])) / sum(checkout_failures)",
            vec![unknown("checkout_failures", &[])],
        ),
        (
            "monitor_response_time",
            vec![unknown(
                "monitor_response_time",
                &["oneuptime_monitor_response_time"],
            )],
        ),
        // It is in seconds, and a histogram has no series under its plain name.
        (
            "http_server_request_duration_milliseconds_sum",
            vec![unknown(
                "http_server_request_duration_milliseconds_sum",
                &[duration[2], "http_requests_total"],
            )],
        ),
        (
            "http_server_request_duration_seconds",
            vec![unknown("http_server_request_duration_seconds", &duration)],
        ),
        // It has one that nobody sends now: the catalogue lists it, or its old points tell.
        ("rate(queue_size[5m])", vec![no_data("queue_size")]),
        (r#"queue_size{host="a"}"#, vec![no_data("queue_size")]),
        ("nightly_backup", vec![no_data("nightly_backup")]),
        (
            r#"{__name__="nightly.backup"}"#,
            vec![no_data("nightly.backup")],
        ),
        (
            r#"http_requests_total{http_route="/cart"} offset 1w"#,
            vec![json!({ "kind": "NoData", "metric": "http_requests_total", "earlierBy": "1w" })],
        ),
        // Its label is called something else, or is the other service's.
        (
            r#"http_requests_total{status_code="200"}"#,
            vec![missing(
                "http_requests_total",
                &["status_code"],
                &labels_of_requests("http_status_code"),
            )],
        ),
        (
            r#"oneuptime_incident_time_to_resolve_seconds{severity=~"high|low"}"#,
            vec![missing(
                "oneuptime_incident_time_to_resolve_seconds",
                &["severity"],
                &["incidentSeverity"],
            )],
        ),
        // So is a label it is grouped by, joined on, or read for. A range too short comes first.
        (
            "sum by (status_code) (rate(http_requests_total[5m])) > 1e9",
            vec![missing(
                "http_requests_total",
                &["status_code"],
                &labels_of_requests("http_status_code"),
            )],
        ),
        (
            "rate(http_requests_total[5m]) / on (http_status_code) \
             rate(http_server_request_duration_seconds_count[5m])",
            vec![missing(duration[1], &["http_status_code"], &["http_route"])],
        ),
        (
            r#"label_replace(http_requests_total, "url", "$1", "zone", "(.*)") > 1e9"#,
            vec![missing(
                "http_requests_total",
                &["zone"],
                &labels_of_requests("customer"),
            )],
        ),
        (
            "sum by (jobb) (rate(http_requests_total[1m]))",
            vec![
                short_range("1m"),
                missing("http_requests_total", &["jobb"], &labels_of_requests("job")),
            ],
        ),
        // It has the labels, and other values: which matcher keeps nothing is told alone.
        (
            r#"http_requests_total{job="shop", http_status_code=~"5.."}"#,
            vec![no_match(
                "http_requests_total",
                &[r#"http_status_code=~"5..""#],
            )],
        ),
        (
            r#"http_requests_total{http_status_code="402", http_route="/cart"}"#,
            vec![no_match(
                "http_requests_total",
                &[r#"http_status_code="402""#, r#"http_route="/cart""#],
            )],
        ),
        (
            r#"oneuptime_incident_time_to_resolve_seconds{incidentSeverity="low"}"#,
            vec![no_match(
                "oneuptime_incident_time_to_resolve_seconds",
                &[r#"incidentSeverity="low""#],
            )],
        ),
        // Everything is there, and the query leaves nothing of it.
        (
            "histogram_quantile(0.9, sum(rate(http_server_request_duration_seconds_bucket[5m])))",
            vec![json!({ "kind": "NoBucketLabel" })],
        ),
        (
            "sum(rate(http_requests_total[1m]))",
            vec![short_range("1m")],
        ),
        ("rate(http_requests_total[30s])", vec![short_range("30s")]),
        (
            "http_requests_total > 1e9",
            vec![json!({ "kind": "NothingMatched" })],
        ),
        (
            "http_requests_total unless http_requests_total",
            vec![json!({ "kind": "NothingMatched" })],
        ),
        // More than one, the most serious first, each once.
        (
            r#"queue_size * http_requests_total{jobb="shop"} * checkout_failures * queue_size"#,
            vec![
                unknown("checkout_failures", &[]),
                missing("http_requests_total", &["jobb"], &labels_of_requests("job")),
                no_data("queue_size"),
            ],
        ),
        // It answers nothing because its metric is there, and that is no riddle. And what
        // everything is searched for names no metric to tell anything of.
        ("absent(http_requests_total)", vec![]),
        (r#"{job="nobody"}"#, vec![]),
    ] {
        let told = project.reasons(query, false, &[]).await?;
        assert_eq!(told, Value::Array(reasons), "{query}");
    }

    // A table is worked out once, at the end of its time: a metric that is in the chart of an
    // hour may be old by then.
    let evictions = "cache_evictions";
    assert!(project.answers(evictions, false, &[]).await?);
    assert_eq!(
        project.reasons(evictions, true, &[]).await?,
        json!([no_data(evictions)])
    );
    Ok(())
}

/// Grafana's macros are filled in as they were when the query was run: `$__rate_interval` is long
/// enough for what is sent each minute, so its range is no reason (#22196).
#[tokio::test]
async fn a_range_of_a_macro_is_as_long_as_it_was_when_the_query_was_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, pool).await?;
    let nothing_matched = json!({ "kind": "NothingMatched" });
    for (range, is_instant, reason) in [
        ("$__rate_interval", false, &nothing_matched),
        ("$__rate_interval", true, &nothing_matched),
        ("$__interval", false, &short_range("15s")),
    ] {
        let query = format!("rate(http_requests_total[{range}]) > 1e9");
        let expected = json!([reason]);
        let mut told = Value::Null;
        // The first may not wait until a busy ClickHouse says how often the metric is sent.
        for _ in 0..30 {
            told = project.told(&query, is_instant, &[]).await?;
            if told == expected {
                break;
            }
        }
        assert_eq!(told, expected, "{query}, {is_instant}");
    }
    Ok(())
}

/// Whoever may read some of the services is told of those metrics and labels alone: the others
/// are not there, as far as they are told.
#[tokio::test]
async fn nobody_is_told_of_what_is_not_theirs_to_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Project::of(clickhouse, pool).await?;

    let declined = "payments_declined_total";
    let mistyped = "payment_declined_total";
    let by_customer = r#"http_requests_total{customer="acme"}"#;
    assert!(project.answers(declined, false, &[]).await?);
    assert!(project.answers(by_customer, false, &[]).await?);
    assert_eq!(
        project.reasons(mistyped, false, &[]).await?,
        json!([unknown(mistyped, &[declined])])
    );
    for limit in [
        ("x-ou-readable-ids", TEST_SERVICE_ID),
        ("x-ou-blocked-ids", BANK_ID),
    ] {
        for (query, reason) in [
            (declined, unknown(declined, &[])),
            (mistyped, unknown(mistyped, &[])),
            (
                by_customer,
                missing(
                    "http_requests_total",
                    &["customer"],
                    &[
                        "http_route",
                        "http_status_code",
                        "job",
                        "resource_service_name",
                    ],
                ),
            ),
        ] {
            let told = project.reasons(query, false, &[limit]).await?;
            assert_eq!(told, json!([reason]), "{query} for {limit:?}");
        }
    }
    Ok(())
}

/// The body of a question about `query` in the hour before `end`.
fn question(query: &str, end: DateTime<Utc>) -> Value {
    json!({ "query": query, "startTime": end - Duration::hours(1), "endTime": end })
}

#[tokio::test]
async fn asking_why_reads_within_limits_and_once_a_minute() -> TestResult {
    let mock = MockClickHouse::start(|request| {
        // Points with one label, and none that a matcher of it keeps.
        let points = json!({
            "name": "http_requests", "pointType": "Sum", "attributeNames": ["job"],
        });
        let is_of_names = request.contains("AS attributeNames");
        let rows = if is_of_names { vec![points] } else { vec![] };
        (200, ndjson(&rows))
    })
    .await?;
    let router = mock.router()?;
    let ask = async |query: &str, end: DateTime<Utc>| {
        let body = Some(question(query, end));
        send_json(&router, Method::POST, PATH, &owner_headers(), body).await
    };
    // A time that ended long ago is asked about as it is: only one that ends now is moved.
    let end = sent_at()? - Duration::days(1);
    let query = r#"rate(http_requests{job="shop", job!="bank"}[5m])"#;
    let expected = json!({
        "reasons": [no_match("http_requests", &[r#"job="shop""#, r#"job!="bank""#])]
    });
    let (status, answer) = ask(query, end).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(serde_json::from_str::<Value>(&answer)?, expected);

    // The points of the metric that are read, and each read within a budget.
    let requests = mock.requests.lock().clone();
    let statements: Vec<String> = requests
        .iter()
        .map(|request| inlined_statement(request))
        .collect();
    let of_points: Vec<&String> = statements
        .iter()
        .filter(|statement| statement.contains("MetricItemV3"))
        .collect();
    assert_eq!(of_points.len(), 3, "{statements:#?}");
    for statement in &of_points {
        for limit in [
            format!("projectId = '{TEST_TENANT_ID}'"),
            " AND name IN [".to_string(),
            "'http_requests'".to_string(),
            " AND time >= ".to_string(),
            " AND time < ".to_string(),
        ] {
            assert!(statement.contains(&limit), "{limit} in {statement}");
        }
    }
    for request in &requests {
        for limit in [
            "max_rows_to_read",
            "max_execution_time",
            "read_overflow_mode",
        ] {
            assert!(request.contains(limit), "{limit} in {request}");
        }
    }

    // Whoever has the same dashboard open is told the same, and nothing is read for them.
    for _ in 0..3 {
        let (_, again) = ask(query, end).await?;
        assert_eq!(again, answer);
    }
    assert_eq!(mock.request_count(), requests.len());
    // Another question is another matter.
    ask("rate(http_requests[5m])", end).await?;
    assert!(mock.request_count() > requests.len());
    Ok(())
}

/// What is not found out in time is not told: a wrong reason would be worse than none.
#[tokio::test]
async fn a_clickhouse_that_is_busy_tells_no_reason() -> TestResult {
    let mock = MockClickHouse::start(|_| (408, TIMED_OUT.to_string())).await?;
    let router = mock.router()?;
    let body = Some(question("http_requests", sent_at()?));
    let (status, answer) = send_json(&router, Method::POST, PATH, &owner_headers(), body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        serde_json::from_str::<Value>(&answer)?,
        json!({ "reasons": [] })
    );
    Ok(())
}

#[tokio::test]
async fn a_question_that_is_none_and_one_that_is_not_theirs_read_nothing() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let end = sent_at()?;
    let owner = owner_headers();
    for (body, told) in [
        (json!({}), "The query is required."),
        (json!({ "query": "up" }), "startTime is required."),
        // In the words of the parser.
        (question("sum(up", end), ""),
        (
            json!({ "query": "up", "startTime": end, "endTime": end - Duration::hours(1) }),
            "startTime is after endTime.",
        ),
    ] {
        let (status, answer) =
            send_json(&router, Method::POST, PATH, &owner, Some(body.clone())).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert!(answer.contains(told), "{body}: {answer}");
    }

    // A visitor of a public dashboard is nobody the server knows.
    for headers in [
        vec![],
        vec![("tenantid", TEST_TENANT_ID)],
        vec![
            ("tenantid", TEST_TENANT_ID),
            ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
            ("x-ou-permissions", "ReadTelemetryServiceLog"),
        ],
    ] {
        let body = Some(question("http_requests", end));
        let (status, answer) = send_json(&router, Method::POST, PATH, &headers, body).await?;
        assert!(status.is_client_error(), "{headers:?}: {status} {answer}");
        assert!(!answer.contains("reasons"), "{headers:?}: {answer}");
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}
