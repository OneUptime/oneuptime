//! A filter is worked out on the rows its caller may read, and says nothing of any other.
//!
//! ClickHouse keeps the rows of several projects side by side, and those of the services a member
//! may read beside those kept from them. A condition that failed on some of them and not on
//! others would tell, by whether the request fails, what they hold.

use crate::common::{
    ndjson, send_json, telemetry_row, url_encoded, HeaderCallers, MockClickHouse, TEST_SERVICE_ID,
    TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::{fresh_clickhouse_tables, logged_queries};
use ou_db_ch::{ClickHouseClient, MAX_PATTERN_CHARACTERS};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

const TABLES: [&str; 7] = [
    "ExceptionItemV3",
    "KubernetesCostAllocationV1",
    "LogItemV3",
    "MetricItemV3",
    "MutableMetricItem",
    "ProfileItemV3",
    "SpanItemV3",
];

const ANOTHER_PROJECT: &str = "11111111-1111-1111-1111-111111111112";
const ANOTHER_SERVICE: &str = "33333333-3333-4000-8000-000000000002";

/// What the rows say that the caller may not read, and what the caller's own do.
const THEIRS: &str = "pq3a77";
const MINE: &str = "kv0c42";

/// A metric whose points are written again while what they measure goes on, in a table of its own.
const INCIDENTS: &str = "oneuptime.incident.count";

/// The start of a guess at what others' rows say: one that is right, and one that is wrong.
const GUESSES: [&str; 2] = ["pq3", "xw4"];
/// The start of what the caller's own rows say.
const KNOWN: &str = "kv0";

/// A regular expression that OneUptime compiles, and ClickHouse only when it is half as long.
const TOO_LARGE: &str = r"\\pL{600}";

/// A member who may read one service, and the one cluster with the same ID.
const MEMBER: [(&str, &str); 4] = [
    ("tenantid", TEST_TENANT_ID),
    ("x-ou-user-id", "22222222-2222-2222-2222-222222222222"),
    ("x-ou-permissions", "ProjectOwner"),
    ("x-ou-readable-ids", TEST_SERVICE_ID),
];

/// When the rows were written: in what a monitor looks back at.
fn minutes_ago() -> DateTime<Utc> {
    Utc::now() - TimeDelta::minutes(10)
}

/// A row of each table that says `text`, and has an attribute of that name.
fn rows(
    at: DateTime<Utc>,
    (project, service): (&str, &str),
    text: &str,
) -> Vec<(&'static str, Value)> {
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let of_table = [
        (
            "ExceptionItemV3",
            json!({
                "message": text, "exceptionType": text, "release": text, "fingerprint": text,
                "sessionId": "s-1",
            }),
        ),
        (
            "KubernetesCostAllocationV1",
            json!({
                "kubernetesClusterId": service, "windowStart": time, "windowEnd": time,
                "namespace": text, "labels": { "api.key": text }, "labelKeys": ["api.key"],
            }),
        ),
        (
            "LogItemV3",
            json!({
                "body": "payment failed", "severityText": text, "severityNumber": 17,
                "traceId": "t-1",
            }),
        ),
        (
            "MetricItemV3",
            json!({ "name": "payments", "metricPointType": "Gauge", "value": 1, "traceId": "t-1" }),
        ),
        // For Prometheus, which looks in both tables, this is the metric below.
        (
            "MetricItemV3",
            json!({ "name": "oneuptime_incident_count", "metricPointType": "Gauge", "value": 1 }),
        ),
        (
            "MutableMetricItem",
            json!({
                "name": INCIDENTS, "metricPointId": text, "metricPointType": "Gauge", "value": 1,
                "version": 1, "isDeleted": false,
            }),
        ),
        (
            "ProfileItemV3",
            json!({ "startTime": time, "endTime": time, "profileType": text }),
        ),
        (
            "SpanItemV3",
            json!({
                "startTime": time, "endTime": time, "name": text, "kind": text,
                "traceId": "t-1", "sessionId": "s-1",
            }),
        ),
    ];
    of_table
        .into_iter()
        .map(|(table, more)| {
            let mut row = telemetry_row(at, more);
            row["_id"] = json!(format!("{project}/{service}/{text}"));
            row["projectId"] = json!(project);
            row["primaryEntityId"] = json!(service);
            row["attributes"] = json!({ "api.key": text, text: "1" });
            row["attributeKeys"] = json!(["api.key", text]);
            row["entityKeys"] = json!([text]);
            (table, row)
        })
        .collect()
}

/// The rows that the caller may not read: of another project, and of a service kept from them.
fn rows_of_others(at: DateTime<Utc>) -> Vec<(&'static str, Value)> {
    [
        rows(at, (ANOTHER_PROJECT, TEST_SERVICE_ID), THEIRS),
        rows(at, (TEST_TENANT_ID, ANOTHER_SERVICE), THEIRS),
    ]
    .concat()
}

/// Writes `of_rows`, those of a table in one part.
async fn store(clickhouse: &ClickHouseClient, of_rows: Vec<(&'static str, Value)>) -> TestResult {
    for table in TABLES {
        let of_table: Vec<Value> = of_rows
            .iter()
            .filter(|(name, _)| *name == table)
            .map(|(_, row)| row.clone())
            .collect();
        if !of_table.is_empty() {
            clickhouse
                .insert_json_each_row_bytes(table, ndjson(&of_table).as_bytes())
                .await?;
        }
    }
    Ok(())
}

fn router(clickhouse: &ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )))
}

/// What a request filters by: an attribute that begins with `guess`, and has nothing of
/// `patterns`.
#[derive(Clone, Copy)]
struct Asked<'a> {
    guess: &'a str,
    /// As wildcards.
    patterns: &'a [String],
    /// As one regular expression.
    pattern: &'a str,
}

/// A request that filters the rows of a project: its path and its body.
type Door = (String, Option<Value>);

/// Whether a door filters by regular expressions: the ones Loki and Prometheus have.
fn is_regex_door((path, _): &Door) -> bool {
    path.starts_with("/loki/") || path.starts_with("/prometheus/")
}

/// Every request that filters by what its caller writes, for the time around `at`.
fn doors(at: DateTime<Utc>, asked: Asked<'_>) -> Vec<Door> {
    let begins = json!({ "_type": "StartsWith", "value": asked.guess });
    let has_none = json!({ "_type": "NotWildcard", "value": asked.patterns });
    let attributes = json!({ "api.key": [begins, has_none] });
    let (from, to) = (at - TimeDelta::hours(1), at + TimeDelta::minutes(5));
    let mut doors = Vec::new();

    for (path, more) in [
        ("logs/histogram", json!({})),
        (
            "logs/facets",
            json!({ "facetKeys": ["severityText", "api.key"] }),
        ),
        ("logs/analytics", json!({})),
        (
            "logs/analytics",
            json!({ "chartType": "toplist", "groupBy": ["api.key"] }),
        ),
        (
            "logs/analytics",
            json!({ "chartType": "table", "groupBy": ["severityText"] }),
        ),
        ("logs/error-patterns", json!({})),
        (
            "logs/error-pattern-correlation",
            json!({ "pattern": "payment failed" }),
        ),
        ("logs/export", json!({})),
        (
            "logs/drop-filter-estimate",
            json!({
                "filterQuery": format!(
                    "severityText LIKE '{}%' AND NOT severityText LIKE '{}%'",
                    asked.guess, asked.pattern
                ),
            }),
        ),
        ("traces/histogram", json!({})),
        (
            "traces/facets",
            json!({ "facetKeys": ["name", "api.key", "statusCode"] }),
        ),
        ("traces/analytics", json!({})),
        ("traces/insights", json!({})),
        ("traces/session-count", json!({})),
        (
            "metrics/facets",
            json!({ "facetKeys": ["name", "api.key"] }),
        ),
        (
            "metrics/facets",
            json!({ "facetKeys": ["name", "api.key"], "metricNames": [INCIDENTS] }),
        ),
        ("metrics/insights", json!({})),
        (
            "metrics/has-exemplars",
            json!({ "metricNames": ["payments"] }),
        ),
        ("metrics/for-trace", json!({ "traceId": "t-1" })),
        ("exceptions/histogram", json!({})),
        (
            "exceptions/facets",
            json!({ "facetKeys": ["exceptionType", "api.key"] }),
        ),
        (
            "exceptions/facets",
            json!({ "facetKeys": ["release"], "facetSearchText": { "release": asked.guess } }),
        ),
        ("exceptions/session-count", json!({})),
    ] {
        let mut body = json!({
            "startTime": from, "endTime": to, "bucketSizeInMinutes": 60, "attributes": attributes,
        });
        for (key, value) in more.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        doors.push((format!("/telemetry/{path}"), Some(body)));
    }
    for (signal, body) in [
        (
            "logs",
            json!({ "logMonitor": { "attributes": attributes, "lastXSecondsOfLogs": 300 } }),
        ),
        (
            "traces",
            json!({ "traceMonitor": { "attributes": attributes, "lastXSecondsOfSpans": 300 } }),
        ),
        (
            "profiles",
            json!({
                "attributes": attributes, "profileType": asked.guess,
                "lastXSecondsOfProfiles": 3600,
            }),
        ),
    ] {
        doors.push((format!("/telemetry/{signal}/monitor-preview"), Some(body)));
    }

    // The records themselves, by their attributes and by their own columns.
    let is_not_before = json!({ "_type": "GreaterThanOrEqual", "value": asked.guess });
    for (path, filters) in [
        ("logs", json!({ "attributes": attributes })),
        ("logs", json!({ "severityText": [begins, has_none] })),
        ("logs", json!({ "severityText": begins, "body": has_none })),
        (
            "logs",
            json!({ "attributes": { "api.key": begins }, "body": has_none }),
        ),
        ("span", json!({ "attributes": attributes })),
        ("span", json!({ "name": [begins, has_none] })),
        ("metrics", json!({ "attributes": attributes })),
        ("exceptions", json!({ "attributes": attributes })),
        ("exceptions", json!({ "release": [begins, has_none] })),
        (
            "exceptions",
            json!({ "message": has_none, "release": begins }),
        ),
        (
            "exceptions",
            json!({ "message": has_none, "release": is_not_before }),
        ),
        (
            "kubernetes-cost-allocation",
            json!({ "labels": { "api.key": has_none }, "namespace": begins }),
        ),
        (
            "kubernetes-cost-allocation",
            json!({ "labels": { "api.key": has_none }, "namespace": is_not_before }),
        ),
    ] {
        let list = json!({ "query": filters, "select": { "_id": true } });
        doors.push((format!("/{path}/get-list"), Some(list)));
        let count = json!({ "query": filters, "exact": true });
        doors.push((format!("/{path}/count"), Some(count)));
    }

    for name in ["payments", INCIDENTS] {
        let time = json!({ "_type": "InBetween", "startValue": from, "endValue": to });
        let summed = json!({
            "query": { "name": name, "time": time, "attributes": attributes },
            "aggregationType": "Sum", "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time", "startTimestamp": from, "endTimestamp": to,
            "limit": 10, "skip": 0,
        });
        doors.push((
            "/metrics/aggregate".to_string(),
            Some(json!({ "aggregateBy": summed })),
        ));
    }

    let Asked { guess, pattern, .. } = asked;
    let (from, to) = (from.timestamp(), to.timestamp());
    let hour = format!("start={from}&end={to}");
    let labels = format!(r#"api_key=~"{guess}.*", api_key!~"{pattern}""#);
    let logs = url_encoded(&format!("{{{labels}}}"));
    let lines = url_encoded(&format!(
        r#"{{api_key=~"{guess}.*"}} !~ "{pattern}" != "nothing""#
    ));
    let counted = url_encoded(&format!("count_over_time({{{labels}}}[1h])"));
    let points = url_encoded(&format!("payments{{{labels}}}"));
    let incidents = url_encoded(&format!("oneuptime_incident_count{{{labels}}}"));
    let gets = [
        format!("/loki/loki/api/v1/query_range?query={logs}&{hour}"),
        format!("/loki/loki/api/v1/query_range?query={lines}&{hour}"),
        format!("/loki/loki/api/v1/query?query={counted}&time={to}"),
        format!("/loki/loki/api/v1/labels?query={logs}&{hour}"),
        format!("/loki/loki/api/v1/label/api_key/values?query={logs}&{hour}"),
        format!("/loki/loki/api/v1/series?match[]={logs}&{hour}"),
        format!(
            "/prometheus/api/v1/query?query={points}&time={}",
            at.timestamp() + 60
        ),
        format!("/prometheus/api/v1/query_range?query={points}&{hour}&step=60"),
        format!("/prometheus/api/v1/query_range?query={incidents}&{hour}&step=60"),
        format!("/prometheus/api/v1/series?match[]={points}&{hour}"),
        format!("/prometheus/api/v1/labels?match[]={points}&{hour}"),
        format!("/prometheus/api/v1/label/api_key/values?match[]={points}&{hour}"),
    ];
    doors.extend(gets.map(|path| (path, None)));
    doors
}

/// Requests that search `text` in the rows that say `value`.
fn searches_beside_a_value(at: DateTime<Utc>, value: &str, text: &str) -> Vec<Door> {
    let (from, to) = (at - TimeDelta::hours(1), at + TimeDelta::minutes(5));
    let search = json!({ "_type": "Search", "value": text });
    // With a search of the same attribute, in front where the order is the caller's.
    let is_value = json!({ "api.key": [search, { "_type": "EqualTo", "value": value }] });
    let searched = json!({ "api.key": search });
    let mut doors = Vec::new();

    for (path, more) in [
        (
            "logs/histogram",
            json!({ "attributes": is_value, "bodySearchText": text }),
        ),
        (
            "logs/histogram",
            json!({ "severityTexts": [value], "attributes": searched, "bodySearchText": text }),
        ),
        (
            "logs/histogram",
            json!({ "entityKeys": [value], "attributes": searched, "bodySearchText": text }),
        ),
        (
            "logs/facets",
            json!({
                "facetKeys": [value], "facetSearchText": { value: text }, "bodySearchText": text,
            }),
        ),
        (
            "logs/analytics",
            json!({ "chartType": "toplist", "groupBy": [value], "bodySearchText": text }),
        ),
        (
            "logs/analytics",
            json!({ "aggregation": "sum", "aggregationField": value, "bodySearchText": text }),
        ),
        (
            "logs/error-patterns",
            json!({ "attributes": is_value, "bodySearchText": text }),
        ),
        (
            "logs/export",
            json!({ "attributes": is_value, "bodySearchText": text }),
        ),
        (
            "logs/drop-filter-estimate",
            json!({
                "attributes": is_value,
                "filterQuery": format!("body LIKE '{text}%d' AND severityText = '{value}'"),
            }),
        ),
        (
            "traces/histogram",
            json!({
                "attributes": is_value, "nameSearchText": text, "spanNameSearches": [text],
                "statusMessageSearchText": text, "attributeSearches": { "api.key": text },
            }),
        ),
        (
            "traces/histogram",
            json!({ "spanNames": [value], "attributes": searched, "nameSearchText": text }),
        ),
        (
            "traces/facets",
            json!({
                "facetKeys": [value], "facetSearchText": { value: text }, "nameSearchText": text,
            }),
        ),
        (
            "traces/facets",
            json!({
                "facetKeys": ["kind"], "facetSearchText": { "kind": text },
                "attributes": { "api.key": value },
            }),
        ),
        (
            "traces/analytics",
            json!({ "chartType": "toplist", "groupBy": [value], "nameSearchText": text }),
        ),
        (
            "traces/insights",
            json!({ "attributes": is_value, "nameSearchText": text }),
        ),
        (
            "traces/session-count",
            json!({ "attributes": is_value, "nameSearchText": text }),
        ),
        (
            "metrics/facets",
            json!({ "facetKeys": [value], "facetSearchText": { value: text } }),
        ),
        ("metrics/insights", json!({ "attributes": is_value })),
        (
            "exceptions/histogram",
            json!({ "fingerprints": [value], "attributes": searched, "messageSearchText": text }),
        ),
        (
            "exceptions/facets",
            json!({
                "facetKeys": [value], "facetSearchText": { value: text },
                "messageSearchText": text,
            }),
        ),
        (
            "exceptions/session-count",
            json!({ "attributes": is_value, "messageSearchText": text }),
        ),
        (
            "logs/monitor-preview",
            json!({ "logMonitor": { "attributes": is_value, "bodySearchText": text } }),
        ),
        (
            "traces/monitor-preview",
            json!({ "traceMonitor": { "attributes": is_value, "spanName": text } }),
        ),
        (
            "profiles/monitor-preview",
            json!({ "attributes": is_value, "lastXSecondsOfProfiles": 3600 }),
        ),
    ] {
        let mut body = json!({ "startTime": from, "endTime": to });
        for (key, value) in more.as_object().into_iter().flatten() {
            body[key] = value.clone();
        }
        doors.push((format!("/telemetry/{path}"), Some(body)));
    }

    for (path, filters) in [
        ("logs", json!({ "attributes": is_value, "body": search })),
        ("logs", json!({ "body": search, "severityText": value })),
        ("span", json!({ "attributes": is_value, "name": search })),
        ("metrics", json!({ "attributes": is_value })),
        ("exceptions", json!({ "message": search, "release": value })),
        (
            "kubernetes-cost-allocation",
            json!({ "labels": { "api.key": search }, "namespace": value }),
        ),
    ] {
        let list = json!({ "query": filters, "select": { "_id": true } });
        doors.push((format!("/{path}/get-list"), Some(list)));
        let count = json!({ "query": filters, "exact": true });
        doors.push((format!("/{path}/count"), Some(count)));
    }

    // For the labels of logs no index is asked.
    let labels = format!(r#"api_key=~".*{text}.*", api_key="{value}""#);
    let logs = url_encoded(&format!("{{{labels}}}"));
    let points = url_encoded(&format!("payments{{{labels}}}"));
    let (from, to) = (from.timestamp(), to.timestamp());
    for path in [
        format!("/loki/loki/api/v1/query_range?query={logs}&start={from}&end={to}"),
        format!("/prometheus/api/v1/query_range?query={points}&start={from}&end={to}&step=60"),
    ] {
        doors.push((path, None));
    }
    doors
}

/// The answer to a request, without what it says of the request itself: the time a monitor was
/// looked back from, and the guess.
async fn ask(
    clickhouse: &ClickHouseClient,
    (path, body): &Door,
) -> Result<(StatusCode, String), TestError> {
    let method = match body {
        Some(_) => Method::POST,
        None => Method::GET,
    };
    let (status, answer) =
        send_json(&router(clickhouse), method, path, &MEMBER, body.clone()).await?;
    let mut answer = match serde_json::from_str::<Value>(&answer) {
        Ok(Value::Object(mut answer)) if path.ends_with("/monitor-preview") => {
            answer.retain(|name, _| !["startTime", "endTime"].contains(&name.as_str()));
            Value::Object(answer).to_string()
        }
        _ => answer,
    };
    for guess in GUESSES {
        answer = answer.replace(guess, "");
    }
    Ok((status, answer))
}

/// Wildcards that no row has, which ClickHouse hands to a matcher that cannot take them when it is
/// left to choose one.
fn wildcards() -> Vec<String> {
    ('a'..='j')
        .map(|letter| format!("*{letter}{}c*", "?".repeat(100)))
        .collect()
}

/// ClickHouse remembers which parts of a table had no row for a condition, and leaves them out when
/// it is asked that again. Here it is to look.
const REMEMBERS_NOTHING: [(&str, &str); 1] = [("use_query_condition_cache", "0")];

/// The statements that were asked of ClickHouse with `text` in them.
async fn asked_with(
    clickhouse: &ClickHouseClient,
    text: &str,
) -> Result<BTreeSet<String>, TestError> {
    let logged = logged_queries(clickhouse).await?;
    let statements = logged.into_iter().map(|logged| logged.query);
    Ok(statements
        .filter(|statement| statement.contains(text))
        .collect())
}

/// What the rows of others say shows in no answer: neither in its rows nor in whether it has any.
/// Nor does it in how much is read, which whoever asks could tell by the time it takes.
#[tokio::test]
async fn an_answer_does_not_tell_what_the_rows_of_others_say() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let at = minutes_ago();
    let mine = rows(at, (TEST_TENANT_ID, TEST_SERVICE_ID), MINE);
    store(&clickhouse, [rows_of_others(at), mine].concat()).await?;

    let wildcards = wildcards();
    // With a word that is kept out of ClickHouse's own logs.
    let hidden: Vec<String> = [&wildcards[..], &["*union select*".to_string()]].concat();
    let mut told = Vec::new();
    for (patterns, pattern) in [(&wildcards, TOO_LARGE), (&hidden, "no{3}thing")] {
        let asked = |guess| {
            let asked = Asked {
                guess,
                patterns,
                pattern,
            };
            doors(at, asked)
        };
        let [right, wrong] = GUESSES.map(asked);
        for (right, wrong) in right.iter().zip(&wrong) {
            let (status, answer) = ask(&clickhouse, right).await?;
            let is_refused = pattern == TOO_LARGE && is_regex_door(right);
            let expected = match is_refused {
                true => StatusCode::BAD_REQUEST,
                false => StatusCode::OK,
            };
            let to_wrong = ask(&clickhouse, wrong).await?;
            if status != expected || to_wrong != (status, answer.clone()) {
                told.push(format!(
                    "{right:?}\n  a right guess: {status} {answer}\n  a wrong guess: {to_wrong:?}"
                ));
            }
        }
    }
    let [right, wrong] = GUESSES;
    let mut statements = asked_with(&clickhouse, right).await?;
    // ClickHouse refused those with a pattern that is too large.
    statements.retain(|statement| !statement.contains("{600}"));
    assert!(!statements.is_empty());
    for statement in &statements {
        let mut to_read = Vec::new();
        for statement in [statement, &statement.replace(right, wrong)] {
            let asked = format!("EXPLAIN ESTIMATE {statement}");
            let rows = clickhouse.query_with_settings(&asked, &REMEMBERS_NOTHING);
            to_read.push(rows.await?);
        }
        if to_read[0] != to_read[1] {
            told.push(format!(
                "read for a right guess and for a wrong one: {to_read:?}: {statement}"
            ));
        }
    }
    assert!(told.is_empty(), "{}:\n{}", told.len(), told.join("\n"));
    Ok(())
}

/// `statement` with a pattern in the place of each that says `marker` which ClickHouse fails to
/// compile when it comes to a row that is to match it.
fn with_a_pattern_that_fails(statement: &str, marker: &str) -> String {
    /// How a regular expression begins that is compiled before a row is read.
    const TRIED: &str = "if(match('', ";
    let mut failing = String::new();
    let mut rest = statement;
    while let Some(at) = rest.find(marker) {
        let open = rest[..at].rfind('\'').unwrap_or_default();
        let close = at + rest[at..].find('\'').unwrap_or_default();
        let (before, literal) = (&rest[..open], &rest[open..=close]);
        let tried = format!("{TRIED}{literal}), {literal}, {literal})");
        let (before, asked) = match before.strip_suffix(TRIED) {
            Some(before) if rest[before.len()..].starts_with(&tried) => (before, tried.as_str()),
            _ => (before, literal),
        };
        failing.push_str(before);
        failing.push_str(if before.ends_with("ILIKE ") {
            "repeat('_', 100000)"
        } else {
            r"'\\pL{600}'"
        });
        rest = &rest[before.len() + asked.len()..];
    }
    failing.push_str(rest);
    failing
}

/// What the requests of `doors_with` ask ClickHouse, each statement with the path it is of, and with
/// a pattern that fails in the place of the text they are made with.
async fn with_failing_patterns(
    clickhouse: &ClickHouseClient,
    doors_with: impl Fn(&str) -> Vec<Door>,
) -> Result<Vec<(String, String)>, TestError> {
    let marker = |door: usize| format!("marker{door:03}x");
    let paths = doors_with("").into_iter().map(|(path, _)| path);
    let paths: Vec<String> = paths.collect();
    for door in 0..paths.len() {
        let door = &doors_with(&marker(door))[door];
        let (status, answer) = ask(clickhouse, door).await?;
        assert_eq!(status, StatusCode::OK, "{door:?}: {answer}");
    }

    let statements = asked_with(clickhouse, "marker").await?;
    let mut failing = Vec::new();
    for (door, path) in paths.into_iter().enumerate() {
        let marker = marker(door);
        let asked = failing.len();
        for statement in statements.iter().filter(|asked| asked.contains(&marker)) {
            failing.push((path.clone(), with_a_pattern_that_fails(statement, &marker)));
        }
        assert!(failing.len() > asked, "{path} asked ClickHouse nothing");
    }
    Ok(failing)
}

/// Asks `statements`, and says of each that fails how, or of each that does not that it did not.
async fn find(
    clickhouse: &ClickHouseClient,
    statements: &[(String, String)],
    fails: bool,
) -> Vec<String> {
    let mut found = Vec::new();
    for (path, statement) in statements {
        let answer = clickhouse.query_with_settings(statement, &REMEMBERS_NOTHING);
        match answer.await {
            Err(error) if fails => found.push(format!("{path}: {error}\n  {statement}")),
            Ok(_) if !fails => found.push(format!("{path} did not fail:\n  {statement}")),
            _ => {}
        }
    }
    found
}

/// A caller's conditions come after the ones that say what they may read, and ClickHouse keeps
/// them there.
#[tokio::test]
async fn no_condition_of_a_caller_is_worked_out_on_a_row_kept_from_them() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let at = minutes_ago();
    store(&clickhouse, rows_of_others(at)).await?;

    let doors_with = |pattern: &str| {
        let asked = Asked {
            guess: GUESSES[0],
            patterns: &[format!("*{pattern}*")],
            pattern,
        };
        doors(at, asked)
    };
    let failing = with_failing_patterns(&clickhouse, doors_with).await?;
    // Neither on a row nor by an index, which says of a part of the table what the rows of every
    // project in it hold.
    let told = find(&clickhouse, &failing, true).await;
    assert!(told.is_empty(), "{}:\n{}", told.len(), told.join("\n"));

    // Each of them does fail on a row that the caller may read.
    let of_caller = rows(at, (TEST_TENANT_ID, TEST_SERVICE_ID), THEIRS);
    store(&clickhouse, of_caller).await?;
    let missed = find(&clickhouse, &failing, false).await;
    assert!(missed.is_empty(), "{}", missed.join("\n"));
    Ok(())
}

/// A text that is not found fast is searched after the values asked beside it are compared. For
/// those ClickHouse asks an index, which says what the rows of others hold, and a search of the
/// caller's own rows would tell what it said, by how long it takes.
#[tokio::test]
async fn a_text_is_searched_in_the_rows_that_have_the_values_asked_beside_it() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let at = minutes_ago();
    let mine = rows(at, (TEST_TENANT_ID, TEST_SERVICE_ID), MINE);
    store(&clickhouse, [rows_of_others(at), mine].concat()).await?;

    let doors_with = |text: &str| searches_beside_a_value(at, THEIRS, &text.repeat(3));
    let failing = with_failing_patterns(&clickhouse, doors_with).await?;
    let told = find(&clickhouse, &failing, true).await;
    assert!(told.is_empty(), "{}:\n{}", told.len(), told.join("\n"));

    let of_caller = rows(at, (TEST_TENANT_ID, TEST_SERVICE_ID), THEIRS);
    store(&clickhouse, of_caller).await?;
    let missed = find(&clickhouse, &failing, false).await;
    assert!(missed.is_empty(), "{}", missed.join("\n"));
    Ok(())
}

/// The same filters do find a row that the caller may read.
#[tokio::test]
async fn a_filter_finds_the_rows_that_its_caller_may_read() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let at = minutes_ago();
    let mine = rows(at, (TEST_TENANT_ID, TEST_SERVICE_ID), MINE);
    store(&clickhouse, [rows_of_others(at), mine].concat()).await?;

    let wildcards = wildcards();
    let [found, nothing] = [KNOWN, GUESSES[1]].map(|guess| {
        let asked = Asked {
            guess,
            patterns: &wildcards,
            pattern: "no{3}thing",
        };
        doors(at, asked)
    });
    for (found, nothing) in found.iter().zip(&nothing) {
        let (status, answer) = ask(&clickhouse, found).await?;
        assert_eq!(status, StatusCode::OK, "{found:?}: {answer}");
        let (_, empty) = ask(&clickhouse, nothing).await?;
        assert_ne!(answer, empty, "{found:?}");
    }
    Ok(())
}

/// Patterns over the limit are refused for their length, whatever the rows hold: ClickHouse is not
/// asked at all.
#[tokio::test]
async fn patterns_over_the_limit_are_refused_before_any_row_is_read() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let half = "a".repeat(MAX_PATTERN_CHARACTERS / 2);
    for filter in [
        json!({ "_type": "Wildcard", "value": [format!("*{half}"), format!("{half}*")] }),
        json!({ "_type": "StartsWith", "value": format!("{half}{half}a") }),
    ] {
        let of_attributes = json!({ "attributes": { "host": filter } });
        let of_columns = json!({ "query": { "release": filter }, "select": { "_id": true } });
        for (path, body) in [
            ("/telemetry/logs/histogram", of_attributes.clone()),
            ("/telemetry/traces/facets", of_attributes.clone()),
            (
                "/telemetry/logs/monitor-preview",
                json!({ "logMonitor": of_attributes }),
            ),
            (
                "/metrics/get-list",
                json!({ "query": of_attributes, "select": { "_id": true } }),
            ),
            ("/exceptions/get-list", of_columns.clone()),
            ("/exceptions/count", of_columns.clone()),
        ] {
            let (status, answer) =
                send_json(&router, Method::POST, path, &MEMBER, Some(body)).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
            assert!(
                answer.contains("cannot have more than 20,000 characters together"),
                "{path}: {answer}"
            );
        }
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}
