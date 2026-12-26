//! Input nested without end: a query, a program's stacks, the keys of a call to a model. It is
//! refused, or read without a step of the thread's stack for every level. Each test reads it on a
//! thread with a server's stack, which overflows where a server's would: that ends the process.

use crate::common::{ndjson, owner_headers, send_json, MockClickHouse};
use axum::http::{Method, StatusCode};
use ou_analytics_api::llm_conversations::read_call_content;
use ou_analytics_api::promql_loki::{parse_logql, parse_promql, LogQLExpr};
use ou_testkit::{block_on_a_server_thread, on_a_server_thread};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Far more levels than a thread's stack has room for.
const DEEP: usize = 100_000;

/// `query` of as many levels as are read.
fn deepest(query: impl Fn(usize) -> String, is_read: impl Fn(&str) -> bool) -> String {
    let levels = (1..200).rev().find(|levels| is_read(&query(*levels)));
    query(levels.unwrap_or_default())
}

/// What `query` is read as on a server's thread.
fn read_logql(query: String) -> std::io::Result<Result<LogQLExpr, String>> {
    on_a_server_thread(move || parse_logql(&query))
}

/// `inner` between `count` of `open` and as many of `close`.
fn within(open: &str, count: usize, inner: &str, close: &str) -> String {
    format!("{}{inner}{}", open.repeat(count), close.repeat(count))
}

#[test]
fn a_logql_label_filter_of_brackets_in_brackets_is_refused() -> TestResult {
    let filter = within("(", DEEP, r#"level="error""#, ")");
    let refused = read_logql(format!(r#"{{app="api"}} | {filter}"#))?;
    assert_eq!(
        refused.err().as_deref(),
        Some("LogQL query is nested too deeply")
    );
    Ok(())
}

#[test]
fn a_logql_label_filter_after_unwrap_of_brackets_in_brackets_is_refused() -> TestResult {
    let filter = within("(", DEEP, r#"level="error""#, ")");
    let refused = read_logql(format!(
        r#"sum_over_time({{app="api"}} | logfmt | unwrap ms | {filter} [5m])"#
    ))?;
    assert_eq!(
        refused.err().as_deref(),
        Some("LogQL query is nested too deeply")
    );
    Ok(())
}

#[test]
fn a_logql_metric_of_signs_before_signs_is_refused() -> TestResult {
    let refused = read_logql(format!("{}1", "-".repeat(DEEP)))?;
    assert_eq!(
        refused.err().as_deref(),
        Some("LogQL query is nested too deeply")
    );
    Ok(())
}

#[test]
fn a_logql_metric_of_terms_without_end_is_refused() -> TestResult {
    let refused = read_logql(format!("1{}", "+1".repeat(DEEP)))?;
    assert_eq!(
        refused.err().as_deref(),
        Some("LogQL query is nested too deeply")
    );
    Ok(())
}

/// How many terms a query is made of is held to the same limit when they are what an aggregation
/// takes as its parameter, in the parameter of one around it, and so on.
#[test]
fn a_query_of_terms_in_the_parameters_of_parameters_is_refused() -> TestResult {
    let terms = "+1".repeat(100);
    let nested = |metric: &str, levels: usize| {
        format!(
            "{}1{terms}{}",
            "topk(".repeat(levels),
            format!(", {metric}){terms}").repeat(levels)
        )
    };
    let queries = [
        (nested("up", 1), nested("up", 60)),
        (
            nested(r#"rate({app="api"}[5m])"#, 1),
            nested(r#"rate({app="api"}[5m])"#, 60),
        ),
    ];
    let read = on_a_server_thread(move || {
        let [(short_promql, promql), (short_logql, logql)] = queries;
        [
            parse_promql(&short_promql).err(),
            parse_promql(&promql).err(),
            parse_logql(&short_logql).err(),
            parse_logql(&logql).err(),
        ]
    })?;
    let too_deep = |language: &str| Some(format!("{language} is nested too deeply"));
    assert_eq!(
        read,
        [
            too_deep("PromQL expression"),
            too_deep("PromQL expression"),
            too_deep("LogQL query"),
            too_deep("LogQL query"),
        ]
    );
    Ok(())
}

/// What `path` answers `body`, asked on a server's thread, when ClickHouse answers `rows`.
fn answered(
    path: &'static str,
    rows: String,
    body: Value,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    let answer = block_on_a_server_thread(move || async move {
        let sent = async {
            let mock = MockClickHouse::start(move |_| (200, rows.clone())).await?;
            let router = mock.router()?;
            send_json(&router, Method::POST, path, &owner_headers(), Some(body)).await
        };
        sent.await.map_err(|error| error.to_string())
    })??;
    Ok(answer)
}

#[test]
fn a_logql_query_of_twenty_thousand_label_filters_is_answered() -> TestResult {
    let row = json!({
        "time": "2026-05-01 10:00:00.000000000",
        "timeUnixNano": "1777629600000000000",
        "severityText": "Error",
        "body": "payment failed",
        "attributes": {"level": "error", "app": "api"},
        "primaryEntityId": "33333333-3333-4000-8000-000000000001",
    });
    let chain = vec![r#"level!="debug""#; 20_000].join(" and ");
    let (status, answer) = answered(
        "/loki/loki/api/v1/query_range",
        ndjson(&[row]),
        json!({
            "query": format!(r#"{{app="api"}} | {chain}"#),
            "start": "2026-05-01T09:00:00Z",
            "end": "2026-05-01T11:00:00Z",
        }),
    )?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["data"]["resultType"], "streams", "{answer}");
    Ok(())
}

/// The deepest queries there are, each level of which is a step of the stack, and at the end of
/// them all a request to ClickHouse.
#[test]
fn the_deepest_queries_that_are_read_are_answered() -> TestResult {
    let promql = [
        ("(", ")"),
        ("-", ""),
        ("", "+1"),
        ("", "+up"),
        ("1^", ""),
        ("abs(", ")"),
        ("clamp_max(", ", 5)"),
        ("sum(", ")"),
        ("topk(1, ", ")"),
        ("sort(", ")"),
        ("vector(scalar(", "))"),
        ("max_over_time((", ")[5m:1m])"),
        ("label_replace(", r#", "a", "b", "c", "d")"#),
    ];
    let point = ndjson(&[json!({
        "name": "up", "time": "2020-01-01 00:00:00", "value": "2.5",
        "attributes": {"job": "api"},
        "label": "job", "val": "api", "answer": "job", "pointType": "Gauge",
        "severityText": "", "timeUnixNano": 1_577_836_800_000_000_000_u64,
        "body": "line", "cnt": "3", "detected_level": "",
    })]);
    for (before, after) in promql {
        let nested = |levels| format!("{}up{}", before.repeat(levels), after.repeat(levels));
        let query = deepest(nested, |query| parse_promql(query).is_ok());
        let asked = json!({"query": query, "time": 1_577_836_800});
        let (status, answer) = answered("/prometheus/api/v1/query", point.clone(), asked)?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
    }
    for (before, after) in [
        ("(", ")"),
        ("-", ""),
        ("", "+1"),
        ("sum(", ")"),
        ("topk(1, ", ")"),
    ] {
        let nested = |levels| {
            let metric = r#"rate({app="api"} | logfmt [5m])"#;
            format!("{}{metric}{}", before.repeat(levels), after.repeat(levels))
        };
        let query = deepest(nested, |query| parse_logql(query).is_ok());
        let asked = json!({"query": query, "time": 1_577_836_800});
        let (status, answer) = answered("/loki/loki/api/v1/query", point.clone(), asked)?;
        assert_eq!(status, StatusCode::OK, "{query}: {answer}");
    }
    Ok(())
}

/// One stack of a program that called itself, or others, `frames` deep: its leaf first, as it is
/// stored. The row holds what the window's samples come to as well.
fn stack(frames: usize) -> String {
    let stacktrace: Vec<String> = (0..frames)
        .rev()
        .map(|depth| format!("f{depth}@main.go:{depth}"))
        .collect();
    ndjson(&[json!({
        "stacktraceHash": "deep",
        "stacktrace": stacktrace,
        "frameTypes": vec!["go"; frames],
        "totalValue": "250",
        "sampleCount": "5",
        "windowTotal": "250",
        "windowSamples": "5",
        "functionTotal": "250",
        "functionSamples": "5",
    })])
}

#[test]
fn the_flame_graph_of_a_stack_of_a_hundred_thousand_frames_is_answered() -> TestResult {
    let (status, answer) = answered(
        "/telemetry/profiles/flamegraph",
        stack(DEEP),
        json!({"startTime": "2026-05-01T09:00:00Z", "endTime": "2026-05-01T11:00:00Z"}),
    )?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer.matches(r#""functionName""#).count(), DEEP + 1);
    Ok(())
}

#[test]
fn two_flame_graphs_of_a_hundred_thousand_frames_are_compared() -> TestResult {
    let (status, answer) = answered(
        "/telemetry/profiles/diff-flamegraph",
        stack(DEEP),
        json!({
            "baselineStartTime": "2026-05-01T07:00:00Z",
            "baselineEndTime": "2026-05-01T08:00:00Z",
            "comparisonStartTime": "2026-05-01T09:00:00Z",
            "comparisonEndTime": "2026-05-01T10:00:00Z",
        }),
    )?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(answer.matches(r#""functionName""#).count(), DEEP + 1);
    Ok(())
}

#[test]
fn a_function_in_the_middle_of_a_hundred_thousand_frames_is_answered() -> TestResult {
    let (status, answer) = answered(
        "/telemetry/profiles/function-focus",
        stack(DEEP),
        json!({
            "functionName": "f50000",
            "startTime": "2026-05-01T09:00:00Z",
            "endTime": "2026-05-01T11:00:00Z",
        }),
    )?;
    assert_eq!(status, StatusCode::OK);
    // The function itself, the roots of its two trees, and every frame around it once.
    assert_eq!(answer.matches(r#""functionName""#).count(), DEEP + 2);
    Ok(())
}

/// The MCP server reads the answer as JSON, which it reads 127 levels deep: it asks for as many
/// frames as fit.
#[test]
fn a_function_is_read_back_from_a_stack_of_a_thousand_frames_with_those_near_it() -> TestResult {
    let (status, answer) = answered(
        "/telemetry/profiles/function-focus",
        stack(1_000),
        json!({
            "functionName": "f500",
            "startTime": "2026-05-01T09:00:00Z",
            "endTime": "2026-05-01T11:00:00Z",
            "maxFrames": 60,
        }),
    )?;
    assert_eq!(status, StatusCode::OK);
    let answer: Value = serde_json::from_str(&answer)?;
    assert_eq!(answer["totalValue"], 250);
    for (tree, last) in [("callers", "f440"), ("callees", "f560")] {
        let mut names = Vec::new();
        let mut node = &answer[tree];
        while let Some(child) = node["children"].get(0) {
            assert_eq!(child["totalValue"], 250, "{child}");
            names.push(
                child["functionName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
            );
            node = child;
        }
        assert_eq!(names.len(), 60, "{tree}");
        assert_eq!(names.last().map(String::as_str), Some(last), "{tree}");
    }
    Ok(())
}

#[test]
fn a_key_of_a_hundred_thousand_parts_in_a_model_call_is_read() -> TestResult {
    let mut attributes = Map::new();
    let key = format!("gen_ai.tool.call.arguments{}", ".a".repeat(DEEP));
    attributes.insert("gen_ai.operation.name".to_owned(), json!("execute_tool"));
    attributes.insert("gen_ai.tool.name".to_owned(), json!("look_up"));
    attributes.insert(key, json!("order 42"));
    let read = on_a_server_thread(move || {
        let content = read_call_content(Some(&Value::Object(attributes)), &[]);
        format!("{content:?}")
    })?;
    assert!(read.contains("order 42"), "{} characters", read.len());
    Ok(())
}

/// The JSON text of a list that holds `reason`, that text in a list again, and so on, `texts` in
/// each other. Its quotes and backslashes are written by their numbers, so a text in a text is
/// only some characters longer.
fn finish_reason_in_texts(reason: &str, texts: usize, lists: usize) -> String {
    (0..texts).fold(reason.to_owned(), |inside, _| {
        let written = inside.replace('\\', r"\u005c").replace('"', r"\u0022");
        within("[", lists, &format!("\"{written}\""), "]")
    })
}

#[test]
fn a_finish_reason_of_texts_in_texts_without_end_is_left_out() -> TestResult {
    let reasons_of = |reason: String| {
        let attributes = json!({
            "gen_ai.operation.name": "chat",
            "gen_ai.response.finish_reasons": reason,
            "gen_ai.response.finish_reason": "length",
        });
        on_a_server_thread(move || read_call_content(Some(&attributes), &[]).finish_reasons)
    };
    let endless = finish_reason_in_texts("stop", 200, 126);
    assert!(endless.len() < 300_000, "{} characters", endless.len());
    assert_eq!(reasons_of(endless)?, vec!["length"]);
    // Deeper than anybody sends one.
    let read = finish_reason_in_texts("stop", 4, 2);
    assert_eq!(reasons_of(read)?, vec!["stop", "length"]);
    Ok(())
}
