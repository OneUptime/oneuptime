//! Queries about as long as a request may be, which name very many labels or hold very many parts.
//! Each is read and answered in a time in line with its length: what goes through all the names for
//! each label of each series, or through the rest of the query for each of its parts, takes many
//! minutes for them.

use std::time::{Duration, Instant};

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::promql_loki::{check_logql, parse_promql};
use serde_json::{json, Map, Value};

use crate::common::{ndjson, owner_headers, send_json, MockClickHouse};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Far longer than all queries of a test take, on a busy computer too.
const MINUTES: Duration = Duration::from_secs(120);

/// 2026-05-14 16:06:00, in seconds.
const NOW: i64 = 1_778_774_760;

/// As many of `part` as there is room for in a request, with a comma between two.
fn many(part: &str) -> String {
    vec![part; 1_000_000 / (part.len() + 1)].join(",")
}

/// A hundred thousand labels that nothing has.
fn unknown_labels(quote: &str) -> String {
    let labels = (0..100_000).map(|place| format!("{quote}n{place:05}{quote}"));
    labels.collect::<Vec<_>>().join(",")
}

/// The attributes of something of the pod `pod`, with `more` others.
fn attributes(pod: usize, more: usize) -> Map<String, Value> {
    let mut attributes: Map<String, Value> = (0..more)
        .map(|place| (format!("other{place:05}"), json!("1")))
        .collect();
    attributes.insert("pod".to_string(), json!(pod.to_string()));
    attributes
}

/// The series of a metric, one of each of `pods` pods.
fn series(name: &str, pods: usize, more_labels: usize) -> String {
    let rows: Vec<Value> = (0..pods)
        .map(|pod| {
            json!({
                "name": name,
                "metricPointType": "Gauge",
                "attributes": attributes(pod, more_labels),
                "timestampsMs": [NOW * 1_000],
                "values": [pod],
            })
        })
        .collect();
    ndjson(&rows)
}

/// What is found for `query`: how many series or streams there are, or the value of the only one.
async fn found(
    router: &Router,
    path: &str,
    query: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let asked = json!({ "query": query, "time": NOW, "start": NOW - 300, "end": NOW });
    let (status, answer) =
        send_json(router, Method::POST, path, &owner_headers(), Some(asked)).await?;
    let begun: String = query.chars().take(60).collect();
    let told: String = answer.chars().take(300).collect();
    assert_eq!(status, StatusCode::OK, "{begun}: {told}");
    let answer: Value = serde_json::from_str(&answer)?;
    let found = answer["data"]["result"].as_array().ok_or("a result")?;
    Ok(match &found[..] {
        [only] if only["value"][1].is_string() => {
            only["value"][1].as_str().unwrap_or_default().to_string()
        }
        found => format!("{} of them", found.len()),
    })
}

#[test]
fn a_query_of_many_parts_is_read_at_once() -> TestResult {
    let started = Instant::now();
    for query in [
        // Each may be grouped, and says so behind its name or behind its brackets.
        format!("f({})", many("sum(1)")),
        format!("f({})", many("sum(1) by (a)")),
        // A time may be `start()` or `end()`.
        format!("f({})", many("a@-1")),
    ] {
        parse_promql(&query)?;
    }
    // Another filter may follow each without a word between them.
    check_logql(&format!(r#"{{app="api"}} | {}"#, many(r#"(a="b")"#)))?;
    let took = started.elapsed();
    assert!(took < MINUTES, "{took:?}");
    Ok(())
}

#[tokio::test]
async fn labels_are_looked_up_among_the_many_that_a_promql_query_names() -> TestResult {
    let (wide, long) = (series("wide", 10, 20_000), series("long", 10_000, 5));
    let mock = MockClickHouse::start(move |request| {
        let rows = if request.contains("wide") {
            &wide
        } else {
            &long
        };
        (200, rows.clone())
    })
    .await?;
    let router = mock.router()?;

    let names = unknown_labels("");
    let quoted = unknown_labels("\"");
    let started = Instant::now();
    for (query, expected) in [
        (format!("count(sum by ({names}, pod) (wide))"), "10"),
        (format!("count(sum without ({names}) (wide))"), "10"),
        (
            format!(r#"count(count_values by ({names}, pod) ("is", wide))"#),
            "10",
        ),
        (format!("count(wide and on ({names}, pod) wide)"), "10"),
        (format!("count(wide + ignoring ({names}) wide)"), "10"),
        (
            format!("count(long + on (pod) group_left ({names}) long)"),
            "10000",
        ),
        (format!("count(sort_by_label(long, {quoted}))"), "10000"),
    ] {
        let found = found(&router, "/prometheus/api/v1/query", &query).await?;
        assert_eq!(found, expected, "{}", &query[..40]);
        let took = started.elapsed();
        assert!(took < MINUTES, "{took:?} for {}", &query[..40]);
    }
    Ok(())
}

#[tokio::test]
async fn labels_are_looked_up_among_the_many_that_a_logql_query_names() -> TestResult {
    let logs: Vec<Value> = (0..100)
        .map(|pod| {
            json!({
                "timeUnixNano": (NOW - 1).to_string() + "000000000",
                "severityText": "",
                "severityNumber": 9,
                "body": "took 5 ms",
                "attributes": attributes(pod, 2_000),
                // Of logs that ClickHouse counts.
                "started": 1, "ended": 0, "lines": 1.0, "bytes": 9.0, "level": "info",
            })
        })
        .collect();
    let logs = ndjson(&logs);
    let mock = MockClickHouse::start(move |_| (200, logs.clone())).await?;
    let router = mock.router()?;

    let names = unknown_labels("");
    let started = Instant::now();
    for (query, path, expected) in [
        (
            format!(r#"{{pod=~".+"}} | keep {names}, pod"#),
            "query_range",
            "100 of them",
        ),
        (
            format!(r#"{{pod=~".+"}} | drop {names}"#),
            "query_range",
            "100 of them",
        ),
        (
            format!(r#"count_over_time({{pod=~".+"}} | keep {names}, pod [5m])"#),
            "query",
            "100 of them",
        ),
        (
            format!(r#"count(sum by ({names}, pod) (rate({{pod=~".+"}} | logfmt [5m])))"#),
            "query",
            "100",
        ),
        (
            format!(
                r#"count(sum_over_time({{pod=~".+"}} | unwrap other00001 [5m]) by ({names}, pod))"#
            ),
            "query",
            "100",
        ),
    ] {
        let path = format!("/loki/loki/api/v1/{path}");
        let found = found(&router, &path, &query).await?;
        assert_eq!(found, expected, "{}", &query[..40]);
        let took = started.elapsed();
        assert!(took < MINUTES, "{took:?} for {}", &query[..40]);
    }
    Ok(())
}
