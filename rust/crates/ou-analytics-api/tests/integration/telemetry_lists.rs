//! The lists people choose from: the attributes and values the explorers' filters offer, and the
//! metrics, labels and series Grafana does. A project of any size gets them (#17228).

use std::collections::BTreeSet;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::telemetry_api::VariableValues;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::{json, Value};

use crate::common::{
    inlined_statement, most_rows_read, ndjson, owner_headers, send_json, telemetry_row,
    HeaderCallers, MockClickHouse, TEST_SERVICE_ID, TEST_TENANT_ID, TIMED_OUT,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Rows of each signal in the last day: more than one lookup may read.
const ROWS: u32 = 2_000_000;

/// Pods, and metrics.
const MANY: usize = 5_000;

/// What a list answers: an explorer's to a `body`, Grafana's to a query string.
async fn list(
    router: &Router,
    path: &str,
    body: Option<Value>,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, answer) = asked(router, path, body.as_ref(), &owner_headers()).await?;
    assert_eq!(status, StatusCode::OK, "{path} {body:?}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

async fn asked(
    router: &Router,
    path: &str,
    body: Option<&Value>,
    headers: &[(&str, &str)],
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let method = if body.is_some() {
        Method::POST
    } else {
        Method::GET
    };
    send_json(router, method, path, headers, body.cloned()).await
}

/// The values an explorer offers of an attribute, to somebody who typed `search`.
async fn values(
    router: &Router,
    signal: &str,
    attribute: &str,
    search: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let path = format!("/telemetry/{signal}/get-attribute-values");
    let asked = json!({ "attributeKey": attribute, "searchText": search });
    Ok(list(router, &path, Some(asked)).await?["values"].take())
}

/// `prefix0` up to `prefix4999`, sorted as text.
fn numbered(prefix: &str) -> Vec<String> {
    let mut names: Vec<String> = (0..MANY).map(|n| format!("{prefix}{n}")).collect();
    names.sort_unstable();
    names
}

/// Two million logs, spans and metric points of one project in the last day, of 5,000 pods and
/// 5,000 metrics, each metric of hundreds of pods: the points are stored in the order of their
/// names, and a lookup may read no further than the first few of them. A feature flag was
/// switched on ten minutes ago.
#[tokio::test]
async fn a_project_with_millions_of_rows_gets_its_lists() -> TestResult {
    let tables = [
        "LogItemV3",
        "SpanItemV3",
        "MetricItemV3",
        "MutableMetricItem",
    ];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    for (table, columns, values) in [
        (
            "LogItemV3",
            "time, timeUnixNano, severityText, severityNumber, body",
            "at, toUnixTimestamp64Nano(at), 'Information', 9, 'paid'",
        ),
        ("SpanItemV3", "startTime, endTime, name", "at, at, 'GET'"),
        (
            "MetricItemV3",
            "time, timeUnixNano, name, metricPointType, value",
            "at, toUnixTimestamp64Nano(at), concat('metric.', toString(number % 5000)), 'Gauge', 1",
        ),
    ] {
        clickhouse
            .execute(&format!(
                "INSERT INTO {table} (_id, createdAt, projectId, primaryEntityId, \
                 retentionDate, attributes, {columns}) \
                 WITH number % 86000 AS age, now64(9) - toIntervalSecond(age) AS at, \
                 concat('pod-', toString((number + intDiv(number, 5000)) % 5000)) AS pod \
                 SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', \
                 toDateTime('2099-01-01 00:00:00'), \
                 if(age < 600, map('http.route', '/pay', 'k8s.pod.name', pod, 'flag', 'on'), \
                 map('http.route', '/pay', 'k8s.pod.name', pod)), \
                 {values} FROM numbers({ROWS})"
            ))
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )));

    // The explorers. A lookup of values stops at 10,000 logs or spans that have the attribute,
    // however many there are, and at a million where too few of them do. Of metric points all
    // values are listed.
    let signals = ["logs", "traces", "metrics"];
    for signal in signals {
        let pods = values(&router, signal, "k8s.pod.name", "").await?;
        assert_eq!(pods.as_array().map(Vec::len), Some(100), "{signal}");
        let routes = values(&router, signal, "http.route", "").await?;
        assert_eq!(routes, json!(["/pay"]), "{signal}");
    }
    let read = most_rows_read(&clickhouse, "SELECT DISTINCT attributeValue").await?;
    assert!((10_000..150_000).contains(&read), "{read}");
    for signal in signals {
        assert_eq!(
            values(&router, signal, "flag", "").await?,
            json!(["on"]),
            "{signal}"
        );
        assert_eq!(
            values(&router, signal, "no.such", "").await?,
            json!([]),
            "{signal}"
        );
        let refunds = values(&router, signal, "http.route", "/refund").await?;
        assert_eq!(refunds, json!([]), "{signal}");
        let names = format!("/telemetry/{signal}/get-attributes");
        let names = list(&router, &names, Some(json!({}))).await?;
        let expected = json!(["flag", "http.route", "k8s.pod.name"]);
        assert_eq!(names["attributes"], expected, "{signal}");
    }
    let read = most_rows_read(&clickhouse, "SELECT DISTINCT attributeValue").await?;
    assert!((900_000..1_200_000).contains(&read), "{read}");

    // Grafana, with the time range of a dashboard of the last day.
    let now = Utc::now().timestamp();
    let day = format!("start={}&end={now}", now - 86_400);
    let (pods, metrics) = (json!(numbered("pod-")), json!(numbered("metric_")));
    for (path, expected) in [
        ("prometheus/api/v1/label/k8s_pod_name/values", &pods),
        ("prometheus/api/v1/label/__name__/values", &metrics),
        (
            "prometheus/api/v1/labels",
            &json!([
                "__name__",
                "flag",
                "http_route",
                "instance",
                "job",
                "k8s_pod_name",
                "le",
                "quantile"
            ]),
        ),
        ("loki/loki/api/v1/label/k8s_pod_name/values", &pods),
        (
            "loki/loki/api/v1/label/detected_level/values",
            &json!(["info"]),
        ),
        (
            "loki/loki/api/v1/labels",
            &json!(["detected_level", "flag", "http_route", "k8s_pod_name"]),
        ),
    ] {
        let answer = list(&router, &format!("/{path}?{day}"), None).await?;
        assert_eq!(&answer["data"], expected, "{path}");
        assert_eq!(answer["warnings"], Value::Null, "{path}");
    }
    let metadata = format!("/prometheus/api/v1/metadata?{day}");
    let metadata = list(&router, &metadata, None).await?;
    assert_eq!(
        metadata["data"].as_object().map(|data| data.len()),
        Some(MANY)
    );
    // More than the 1,000 streams Loki's API answers, and it says so.
    let series = list(&router, &format!("/loki/loki/api/v1/series?{day}"), None).await?;
    assert_eq!(series["data"].as_array().map(Vec::len), Some(1_000));
    let warning = series["warnings"][0].as_str().unwrap_or_default();
    assert!(warning.contains("may not be complete"), "{series}");
    Ok(())
}

/// Nothing can be picked for a dashboard's variable but what its picker offers. So it offers every
/// host and service, however many points each of them sends, and one that is typed is found past
/// the first 100: signed in, and on a public page (#20427).
#[tokio::test]
async fn a_picker_offers_every_host_and_service() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    // 99 hosts with 2,000 points of each of five metrics in the last day, stored by metric and
    // then by host. The hundredth began ten minutes ago, with a metric that comes last, as a node
    // of a cluster did.
    let of_hosts = "SELECT leftPad(toString(number % 99), 2, '0') AS place, \
         concat('entity-', place) AS entity, concat('metric.', toString(intDiv(number, 99) % 5)) AS metric, \
         now64(9) - toIntervalSecond(intDiv(number, 495) * 43) AS at, \
         map('resource.host.name', concat('host-', place), \
         'resource.service.name', concat('service-', place), \
         'k8s.pod.name', concat('pod-', toString(number % 5000))) AS attributes FROM numbers(990000)";
    let of_new_ones = "SELECT if(number % 2 = 0, 'host-new', 'node-new') AS entity, \
         'system.uptime' AS metric, now64(9) - toIntervalSecond(number * 60) AS at, \
         mapFilter((k, v) -> v != '', map('resource.host.name', entity, \
         'resource.service.name', 'service-new', \
         'resource.k8s.node.name', if(entity = 'node-new', entity, ''))) AS attributes \
         FROM numbers(10)";
    for points in [of_hosts, of_new_ones] {
        clickhouse
            .execute(&format!(
                "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, name, \
                 time, timeUnixNano, metricPointType, value, retentionDate, attributes) \
                 SELECT toString(generateUUIDv4()), now(), '{TEST_TENANT_ID}', entity, metric, \
                 at, toUnixTimestamp64Nano(at), 'Gauge', 1, toDateTime('2099-01-01 00:00:00'), \
                 attributes FROM ({points})"
            ))
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )));
    let public = VariableValues::new(SnappedWindowCache::default());

    let all_of = |kind: &str| -> Vec<String> {
        let old = (0..99).map(|place| format!("{kind}-{place:02}"));
        old.chain([format!("{kind}-new")]).collect()
    };
    let first_pods: Vec<String> = numbered("pod-").into_iter().take(100).collect();
    let pods_of_499: Vec<String> = std::iter::once("pod-499".to_string())
        .chain((0..10).map(|n| format!("pod-499{n}")))
        .collect();
    for (attribute, scope, typed, offered) in [
        ("service.name", None, "", all_of("service")),
        ("resource.host.name", Some("Host"), "", all_of("host")),
        (
            "resource.host.name",
            Some("Host"),
            "NEW",
            vec!["host-new".to_string()],
        ),
        ("k8s.pod.name", None, "", first_pods),
        ("k8s.pod.name", None, " Pod-499 ", pods_of_499),
        ("k8s.pod.name", None, "pod-5000", Vec::new()),
    ] {
        let asked = json!({
            "attributeKey": attribute, "resourceScope": scope, "searchText": typed,
        });
        let path = "/telemetry/metrics/get-attribute-values";
        let answer = list(&router, path, Some(asked)).await?;
        assert_eq!(answer["values"], json!(offered), "{attribute}: {typed}");
        let now = Utc::now();
        let to_a_visitor = public
            .of_attribute(
                &clickhouse,
                TEST_TENANT_ID,
                attribute,
                scope,
                typed.trim(),
                now,
            )
            .await?;
        assert_eq!(to_a_visitor, offered, "{attribute}: {typed}");
    }
    Ok(())
}

/// What is measured of an incident is written again while it changes, so a list of it is made of
/// all of it: the limits an operator set for reads do not hold for it (#19958).
#[tokio::test]
async fn the_lists_of_measurements_load_under_an_operators_limits() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let metric = "oneuptime.incident.time-to-resolve";
    let measured = Utc::now() - Duration::minutes(10);
    let rows: Vec<Value> = ["high", "low", "medium"]
        .map(|severity| {
            let row = json!({
                "name": metric, "metricPointType": "Gauge", "metricPointId": severity,
                "primaryEntityId": TEST_TENANT_ID, "primaryEntityType": "Incident",
                "value": 60, "version": 1, "isDeleted": false,
                "attributes": { "incidentSeverity": severity },
            });
            telemetry_row(measured, row)
        })
        .into();
    clickhouse
        .insert_json_each_row_bytes("MutableMetricItem", ndjson(&rows).as_bytes())
        .await?;

    let mut config = ClickHouseConfig::new(db.server().base_url.clone());
    config.database = db.database().to_string();
    config.username = db.server().username.clone();
    config.password = db.server().password.clone();
    config.read_ceilings = vec![("max_rows_to_read", 1), ("max_bytes_to_read", 1)];
    let limited = AnalyticsApiState::new(ClickHouseClient::new(config)?, Arc::new(HeaderCallers));
    let router = analytics_router(Arc::new(limited));

    let of_metric = json!({ "metricName": metric, "attributeKey": "incidentSeverity" });
    for (list_of, key, expected) in [
        ("attributes", "attributes", json!(["incidentSeverity"])),
        (
            "attribute-values",
            "values",
            json!(["high", "low", "medium"]),
        ),
    ] {
        let path = format!("/telemetry/metrics/get-{list_of}");
        let mut answer = list(&router, &path, Some(of_metric.clone())).await?;
        if let Some(found) = answer[key].as_array_mut() {
            found.sort_by_key(ToString::to_string);
        }
        assert_eq!(answer[key], expected, "{path}");
    }
    let now = Utc::now().timestamp();
    for (label, values) in [("incidentSeverity", 3), ("__name__", 1)] {
        let path = format!(
            "/prometheus/api/v1/label/{label}/values?start={}&end={now}",
            now - 3_600
        );
        let answer = list(&router, &path, None).await?;
        let found = answer["data"].as_array().map(Vec::len);
        assert_eq!(found, Some(values), "{path}: {answer}");
        assert_eq!(answer["warnings"], Value::Null, "{path}");
    }
    Ok(())
}

/// The requests for lists, each with the rows its largest read may cost.
fn lists() -> Vec<(String, Option<Value>, u64)> {
    let range = json!({
        "attributeKey": "http.route",
        "startTime": "2026-05-14T10:00:00Z",
        "endTime": "2026-05-14T11:00:00Z",
    });
    let mut lists = Vec::new();
    for signal in ["logs", "traces", "metrics", "exceptions", "security-events"] {
        let names = format!("/telemetry/{signal}/get-attributes");
        let rows = if signal == "metrics" { 10 } else { 1 };
        lists.push((names, Some(json!({})), rows));
        let values = format!("/telemetry/{signal}/get-attribute-values");
        lists.push((values, Some(range.clone()), rows));
    }
    for (path, rows) in [
        ("prometheus/api/v1/labels", 10),
        ("prometheus/api/v1/label/http_route/values", 10),
        ("prometheus/api/v1/label/__name__/values", 100),
        ("loki/loki/api/v1/labels", 10),
        ("loki/loki/api/v1/label/http_route/values", 10),
        ("loki/loki/api/v1/label/detected_level/values", 10),
        ("loki/loki/api/v1/series", 10),
    ] {
        let path = format!("/{path}?start=1778752800&end=1778756400");
        lists.push((path, None, rows));
    }
    lists
}

/// One row that every list can be made of.
fn a_row(_: &str) -> (u16, String) {
    let row = json!({
        "attributeKey": "http.route", "attributeValue": "/pay", "answer": "http.route",
        "label": "http.route", "val": "/pay", "name": "queue.depth", "pointType": "Gauge",
        "monotonic": false, "severityText": "Information", "severityNumber": 9,
        "attributes": { "http.route": "/pay" },
    });
    (200, ndjson(&[row]))
}

/// The statement of a list says what it may cost, and that ClickHouse stops there and answers
/// what it found.
#[tokio::test]
async fn a_read_of_a_list_stops_at_its_budget() -> TestResult {
    let mock = MockClickHouse::start(a_row).await?;
    for (path, body, lookups) in lists() {
        let router = mock.router()?;
        mock.requests.lock().clear();
        list(&router, &path, body).await?;
        let statements: Vec<String> = mock
            .requests
            .lock()
            .iter()
            .map(|raw| inlined_statement(raw))
            .filter(|statement| !statement.contains("MutableMetricItem"))
            .collect();
        let budget = format!("max_rows_to_read = {}", lookups * 1_000_000);
        for statement in &statements {
            assert!(
                statement.contains("read_overflow_mode = 'break'"),
                "{path}: {statement}"
            );
            assert!(
                !statement.contains("max_result_rows"),
                "{path}: {statement}"
            );
        }
        assert!(
            statements.last().is_some_and(|last| last.contains(&budget)),
            "{path}: {statements:?}"
        );
    }
    Ok(())
}

/// The same names within the hour, and the same values within five minutes, are answered from
/// what was kept, to those who may read the same telemetry.
#[tokio::test]
async fn a_list_asked_again_does_not_reach_clickhouse() -> TestResult {
    let mock = MockClickHouse::start(a_row).await?;
    let mut limited = owner_headers().to_vec();
    limited.push(("x-ou-readable-ids", TEST_SERVICE_ID));
    for (path, body, _) in lists() {
        let router = mock.router()?;
        let first = list(&router, &path, body.clone()).await?;
        let reads = mock.request_count();
        assert_eq!(list(&router, &path, body.clone()).await?, first, "{path}");
        assert_eq!(mock.request_count(), reads, "{path}");
        let (status, answer) = asked(&router, &path, body.as_ref(), &limited).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        assert!(mock.request_count() > reads, "{path}");
    }

    // The range on screen moves with the clock: within five minutes its values are the same.
    let router = mock.router()?;
    let path = "/telemetry/logs/get-attribute-values";
    let mut reads = Vec::new();
    for (start, end) in [
        ("10:01:00", "11:01:00"),
        ("10:03:30", "11:03:30"),
        ("10:06:00", "11:06:00"),
    ] {
        let body = json!({
            "attributeKey": "http.route",
            "startTime": format!("2026-05-14T{start}Z"),
            "endTime": format!("2026-05-14T{end}Z"),
        });
        let before = mock.request_count();
        list(&router, path, Some(body)).await?;
        reads.push(mock.request_count() - before);
    }
    assert_eq!(reads, [1, 0, 1]);
    Ok(())
}

/// The pickers of a public dashboard ask ClickHouse what the same pickers ask it signed in, and
/// once for those who open the dashboard at the same time or within five minutes (#20422).
#[tokio::test]
async fn a_public_dashboards_pickers_make_the_read_of_the_signed_in_ones() -> TestResult {
    let mock = MockClickHouse::start(a_row).await?;
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(&mock.url))?;
    let values = VariableValues::new(SnappedWindowCache::default());
    let now = Utc::now();
    for scope in [None, Some("Host")] {
        let ask = |typed| {
            values.of_attribute(&clickhouse, TEST_TENANT_ID, "http.route", scope, typed, now)
        };
        let (first, at_the_same_time) = tokio::join!(ask(""), ask(""));
        for found in [first, at_the_same_time, ask("").await, ask("PAY").await] {
            assert_eq!(found?, ["/pay"]);
        }
        assert!(ask("/refund").await?.is_empty(), "{scope:?}");
        // Of the newest minutes, and of the rest of the day.
        let public: Vec<String> = mock.requests.lock().drain(..).collect();
        assert_eq!(public.len(), 2, "{scope:?}");

        let body = json!({
            "attributeKey": "http.route",
            "resourceScope": scope,
            "startTime": now - Duration::days(1),
            "endTime": now,
        });
        let path = "/telemetry/metrics/get-attribute-values";
        list(&mock.router()?, path, Some(body)).await?;
        let signed_in: Vec<String> = mock.requests.lock().drain(..).collect();
        let statements = |requests: &[String]| -> BTreeSet<String> {
            requests.iter().map(|raw| inlined_statement(raw)).collect()
        };
        assert_eq!(statements(&public), statements(&signed_in), "{scope:?}");
    }
    Ok(())
}

/// Of more values than a list holds, somebody signed in finds the others by typing: the telemetry
/// is searched for them. What a visitor types is looked up in the list alone.
#[tokio::test]
async fn what_a_visitor_types_reads_no_telemetry() -> TestResult {
    let mock = MockClickHouse::start(|raw| {
        let rows: Vec<Value> = if inlined_statement(raw).contains(" ILIKE ") {
            vec![json!({ "attributeValue": "pod-last" })]
        } else {
            let pods = (0..=10_000).map(|n| format!("pod-{n:05}"));
            pods.map(|pod| json!({ "attributeValue": pod })).collect()
        };
        (200, ndjson(&rows))
    })
    .await?;
    let router = mock.router()?;
    for (typed, found, reads) in [
        ("last", json!(["pod-last"]), 4),
        ("last", json!(["pod-last"]), 0),
    ] {
        let before = mock.request_count();
        assert_eq!(
            values(&router, "metrics", "k8s.pod.name", typed).await?,
            found
        );
        assert_eq!(mock.request_count() - before, reads, "{typed}");
    }

    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(&mock.url))?;
    let public = VariableValues::new(SnappedWindowCache::default());
    let now = Utc::now();
    for (typed, found, reads) in [
        ("last", Vec::new(), 2),
        ("09999", vec!["pod-09999"], 0),
        ("10000", Vec::new(), 0),
    ] {
        let before = mock.request_count();
        let pods = public
            .of_attribute(
                &clickhouse,
                TEST_TENANT_ID,
                "k8s.pod.name",
                None,
                typed,
                now,
            )
            .await?;
        assert_eq!(pods, found, "{typed}");
        assert_eq!(mock.request_count() - before, reads, "{typed}");
    }
    Ok(())
}

/// A lookup that ran out of time is not tried again at once, one that failed is, and a project
/// that had no telemetry yet is looked at again.
#[tokio::test]
async fn what_was_not_found_is_kept_for_a_moment_or_not_at_all() -> TestResult {
    let mock = MockClickHouse::start(a_row).await?;
    let path = "/telemetry/logs/get-attributes";
    let body = json!({});
    for (status, text, expected, again) in [
        (500, TIMED_OUT, StatusCode::GATEWAY_TIMEOUT, 0),
        (
            500,
            "Code: 60. DB::Exception: Unknown table",
            StatusCode::INTERNAL_SERVER_ERROR,
            1,
        ),
        (200, "", StatusCode::OK, 1),
    ] {
        mock.set_responder(move |_| (status, text.to_string()));
        let router = mock.router()?;
        for reads in [1, again] {
            let before = mock.request_count();
            let (found, answer) = asked(&router, path, Some(&body), &owner_headers()).await?;
            assert_eq!(found, expected, "{text}: {answer}");
            assert_eq!(mock.request_count() - before, reads, "{text}");
        }
    }
    Ok(())
}

/// `#21752`: metric attribute values run with `timeout_overflow_mode = 'throw'` so a timed-out
/// lookup returns 504 and caches `Kept::Stopped` instead of caching an empty 200 list for five
/// minutes.
#[tokio::test]
async fn metric_attribute_values_timeout_returns_504_and_never_caches_empty() -> TestResult {
    let mock = MockClickHouse::start(|_| (500, TIMED_OUT.to_string())).await?;
    let router = mock.router()?;
    let path = "/telemetry/metrics/get-attribute-values";
    let body = json!({
        "attributeKey": "path",
        "startTime": "2026-05-14T10:00:00Z",
        "endTime": "2026-05-14T11:00:00Z",
    });

    // First call hits ClickHouse with `throw`, times out -> 504.
    let (st1, _) = asked(&router, path, Some(&body), &owner_headers()).await?;
    assert_eq!(st1, StatusCode::GATEWAY_TIMEOUT);
    let sent = mock.requests.lock().clone();
    assert!(!sent.is_empty());
    for raw in &sent {
        let sql = inlined_statement(raw);
        assert!(
            sql.contains("timeout_overflow_mode = 'throw'"),
            "metric attribute values must use throw, got: {sql}"
        );
        assert!(
            !sql.contains("timeout_overflow_mode = 'break'"),
            "metric attribute values must not use break, got: {sql}"
        );
    }

    // Second call serves the short-lived `Kept::Stopped` 504 without hitting ClickHouse again
    // (never a cached 200 `{"values": []}`).
    let before = mock.request_count();
    let (st2, _) = asked(&router, path, Some(&body), &owner_headers()).await?;
    assert_eq!(st2, StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(mock.request_count(), before);
    Ok(())
}
