//! The project's own metrics in a dashboard's Data Source widgets, on a server as it is started,
//! over a PostgreSQL and a ClickHouse database of the test's own: by which names a query finds
//! them, what one that finds nothing costs, and what a visitor of a public dashboard is told
//! (#22007), and how far back one from Grafana looks (#22196).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::statement::{format_clickhouse_datetime, format_clickhouse_datetime64};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::ModelEventEmitters;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState};
use ou_domain_platform::testing::ensure_project;
use ou_security::InMemoryRateLimitStore;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::common::{self, send_json, user_headers, TestResult};

/// The tables of ClickHouse that metrics are in.
const METRICS: [&str; 2] = ["MetricItemV3", "MutableMetricItem"];

/// A server over the two databases.
fn server(pool: &PgPool, database: &TestClickHouseDatabase) -> Router {
    let mut clickhouse = ClickHouseConfig::new(database.server().base_url.clone());
    clickhouse.database = database.database().to_string();
    clickhouse.username = database.server().username.clone();
    clickhouse.password = database.server().password.clone();
    let config = PlatformConfig::default().with_clickhouse(clickhouse);
    let store = PgPlatformStore::new(pool.clone(), &config);
    common::router(Arc::new(PlatformDomainState::for_server(
        config,
        Arc::new(store),
        Arc::new(InMemoryRateLimitStore::new()),
        Arc::new(LocalCacheBackend::new(1024)),
        ModelEventEmitters::recording(),
        &EnvSource::new(),
    )))
}

/// Stores a histogram of `project` that its exporter called `http.server.request.duration`, in
/// seconds, of ten requests a minute ago.
async fn store_durations(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project: Uuid,
    now: DateTime<Utc>,
) -> TestResult {
    ensure_project(pool, project).await?;
    sqlx::query(
        r#"INSERT INTO "MetricType" ("_id", "createdAt", "updatedAt", "version", "projectId", "name", "description", "unit", "isMonotonic")
           VALUES (gen_random_uuid(), NOW(), NOW(), 1, $1, 'http.server.request.duration', '', 's', FALSE)"#,
    )
    .bind(project)
    .execute(pool)
    .await?;

    let at = now - Duration::minutes(1);
    let point = json!({
        "_id": Uuid::new_v4().to_string(),
        "projectId": project,
        "primaryEntityId": Uuid::new_v4().to_string(),
        "primaryEntityType": "OpenTelemetry",
        "name": "http.server.request.duration",
        "metricPointType": "Histogram",
        "aggregationTemporality": "Cumulative",
        "time": format_clickhouse_datetime64(at),
        "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
        "attributes": { "http.route": "/cart" },
        "count": 10,
        "sum": 4.5,
        "bucketCounts": [2, 5, 3],
        "explicitBounds": [0.1, 0.5],
        "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
        "createdAt": format_clickhouse_datetime(now),
    });
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", format!("{point}\n").as_bytes())
        .await?;
    Ok(())
}

/// The names of the series that `query` finds in the last hour, each once.
async fn series_found(
    router: &Router,
    headers: &[(&str, &str)],
    query: &str,
) -> TestResult<Vec<String>> {
    let now = Utc::now();
    let body = json!({
        "dataSourceId": "oneuptime-metrics",
        "query": query,
        "startDate": (now - Duration::hours(1)).to_rfc3339(),
        "endDate": now.to_rfc3339(),
        "stepInSeconds": 60,
        "resultKind": "Table",
    });
    let answer = send_json(
        router,
        Method::POST,
        "/api/data-source/query",
        headers,
        &body,
    )
    .await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let answer = answer.json()?;
    let rows = answer["result"]["rows"].as_array().ok_or("no rows")?;
    let mut names: Vec<String> = rows
        .iter()
        .filter_map(|row| Some(row["__name__"].as_str()?.to_string()))
        .collect();
    names.sort_unstable();
    names.dedup();
    Ok(names)
}

/// Stores a dashboard of `project` that everybody may see, with these widgets.
async fn store_public_dashboard(
    pool: &PgPool,
    project: Uuid,
    dashboard: Uuid,
    components: &[Value],
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Dashboard" (
               "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
               "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
               "version", "createdByActorType", "createdAt", "updatedAt"
           ) VALUES ($1, $2, 'Shop', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
    )
    .bind(dashboard)
    .bind(project)
    .bind(format!("shop-{}", dashboard.simple()))
    .bind(json!({ "_type": "DashboardViewConfig", "components": components }))
    .execute(pool)
    .await?;
    Ok(())
}

/// A widget finds a metric as the Metrics page does: by its name with the unit its exporter
/// declared, which the catalogue alone tells, however the query asks for the name. And a query
/// for a metric that is not there reads the names of all metrics once, not with each refresh.
#[tokio::test]
async fn a_widget_finds_metrics_by_the_names_the_metrics_page_gives_them() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&METRICS).await?);
    let router = server(&pool, &database);
    let project = Uuid::new_v4();
    store_durations(&pool, &clickhouse, project, Utc::now()).await?;
    let (owner, tenant) = (Uuid::new_v4().to_string(), project.to_string());
    let headers = user_headers(&owner, &tenant);

    let count = "http_server_request_duration_seconds_count";
    for query in [count, r#"{__name__=~"http_.+_seconds_count"}"#] {
        let found = series_found(&router, &headers, query).await?;
        assert_eq!(found, [count], "{query}");
    }

    for _ in 0..3 {
        let found = series_found(&router, &headers, "checkout_failures").await?;
        assert_eq!(found, [""; 0]);
    }
    clickhouse.execute("SYSTEM FLUSH LOGS query_log").await?;
    let reads = clickhouse
        .execute(&format!(
            "SELECT count() FROM system.query_log WHERE event_date >= yesterday() \
             AND current_database = '{}' AND type = 'QueryFinish' AND is_initial_query \
             AND startsWith(query, 'SELECT name, pointType, max(monotonic)')",
            clickhouse.database()
        ))
        .await?;
    assert_eq!(reads.trim(), "1", "reads of all metric names");
    Ok(())
}

/// Why a query of a public dashboard answers nothing is the project's business: which metrics it
/// has, and what they are called, is not told to a visitor in any part of the answer.
#[tokio::test]
async fn a_visitor_of_a_public_dashboard_is_told_no_reason() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&METRICS).await?);
    let router = server(&pool, &database);
    let (project, dashboard) = (Uuid::new_v4(), Uuid::new_v4());
    let now = Utc::now();
    store_durations(&pool, &clickhouse, project, now).await?;
    let widget = |component_type: &str, query: &str| {
        json!({
            "componentId": component_type,
            "componentType": component_type,
            "arguments": { "query": { "dataSourceId": "oneuptime-metrics", "query": query } },
        })
    };
    // One mistypes the metric, one a label of it.
    let components = [
        widget("DataSourceChart", "http_server_request_durations_count"),
        widget(
            "DataSourceTable",
            r#"http_server_request_duration_seconds_count{route="/cart"}"#,
        ),
    ];
    store_public_dashboard(&pool, project, dashboard, &components).await?;

    for (component, entries) in [("DataSourceChart", "data"), ("DataSourceTable", "rows")] {
        let body = json!({
            "componentId": component,
            "startDate": (now - Duration::hours(1)).to_rfc3339(),
            "endDate": now.to_rfc3339(),
        });
        let path = format!("/api/dashboard/promql-query/{dashboard}");
        let answer = send_json(&router, Method::POST, &path, &[], &body).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
        let told = answer.json()?;
        let mut parts: Vec<&String> = told.as_object().ok_or("an object")?.keys().collect();
        parts.sort_unstable();
        assert_eq!(parts, ["result", "resultKind"], "{told}");
        assert_eq!(told["result"][entries], json!([]), "{told}");
        for secret in ["http_", "route", "seconds"] {
            assert!(!told.to_string().contains(secret), "{secret} in {told}");
        }
    }
    Ok(())
}

/// What a widget from Grafana draws of a metric that is sent once a minute, as OpenTelemetry sends
/// one unless it is told otherwise: `rate()` needs two points in its window, and a window of a
/// minute has one (#22196). So does the same widget on a public dashboard.
#[tokio::test]
async fn a_rate_from_grafana_has_data_of_a_metric_sent_once_a_minute() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&METRICS).await?);
    let router = server(&pool, &database);
    let (project, dashboard) = (Uuid::new_v4(), Uuid::new_v4());
    ensure_project(&pool, project).await?;
    let now = Utc::now();
    let service = Uuid::new_v4().to_string();
    // Two hours of a counter that goes up by 120 a minute.
    let points: String = (0..120)
        .map(|minute| {
            let at = now - Duration::minutes(minute) - Duration::seconds(5);
            let point = json!({
                "_id": Uuid::new_v4().to_string(),
                "projectId": project,
                "primaryEntityId": service,
                "primaryEntityType": "OpenTelemetry",
                "name": "http.requests",
                "metricPointType": "Sum",
                "aggregationTemporality": "Cumulative",
                "isMonotonic": true,
                "time": format_clickhouse_datetime64(at),
                "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
                "attributes": { "http.route": "/cart" },
                "value": 120 * (120 - minute),
                "retentionDate": format_clickhouse_datetime(now + Duration::days(15)),
                "createdAt": format_clickhouse_datetime(now),
            });
            format!("{point}\n")
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", points.as_bytes())
        .await?;

    let query = "sum(rate(http_requests_total[$__rate_interval]))";
    let kinds = [
        ("DataSourceChart", "TimeSeries"),
        ("DataSourceTable", "Table"),
    ];
    let components: Vec<Value> = kinds
        .iter()
        .map(|(component, _)| {
            json!({
                "componentId": component,
                "componentType": component,
                "arguments": { "query": { "dataSourceId": "oneuptime-metrics", "query": query } },
            })
        })
        .collect();
    store_public_dashboard(&pool, project, dashboard, &components).await?;

    let (owner, tenant) = (Uuid::new_v4().to_string(), project.to_string());
    let headers = user_headers(&owner, &tenant);
    let (start, end) = ((now - Duration::hours(1)).to_rfc3339(), now.to_rfc3339());
    for (component, kind) in kinds {
        let ask = json!({
            "dataSourceId": "oneuptime-metrics", "query": query, "resultKind": kind,
            "startDate": start, "endDate": end,
        });
        let visit = json!({ "componentId": component, "startDate": start, "endDate": end });
        let public = format!("/api/dashboard/promql-query/{dashboard}");
        for (path, headers, body) in [
            ("/api/data-source/query", &headers[..], ask),
            (&public, &[], visit),
        ] {
            let is_chart = kind == "TimeSeries";
            let mut entries = Vec::new();
            // The first may not wait until a busy ClickHouse says how often the metric is sent.
            for _ in 0..30 {
                let answer = send_json(&router, Method::POST, path, headers, &body).await?;
                assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.text()?);
                let result = &answer.json()?["result"];
                let told = result[if is_chart { "data" } else { "rows" }].as_array();
                entries = told.cloned().ok_or("no entries")?;
                if !entries.is_empty() {
                    break;
                }
            }
            // Two requests a second, all the time: an hour has 240 steps of 15 seconds.
            let is_whole = if is_chart {
                entries.len() > 200
            } else {
                entries.len() == 1
            };
            assert!(is_whole, "{path}: {entries:?}");
            for entry in entries {
                let value = entry["value"].as_f64().ok_or("no value")?;
                assert!((value - 2.0).abs() < 0.01, "{path}: {entry}");
            }
        }
    }
    Ok(())
}
