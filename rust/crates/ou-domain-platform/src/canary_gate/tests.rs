//! The gate beside Node's own.
//!
//! `fixtures/node_canary_gate.json` holds what was asked of Node's server at `9d77202ce4e` - its
//! body parsers, `CanaryGateAPI.ts`, the evaluation and its statistics, all of it as it ran, but
//! for the rows its telemetry reads were given - and what it answered. The same is asked here, of
//! everything between the request and its answer but the database.

use super::*;
use crate::service_window::read_settings;
use axum::http::{header, HeaderMap, HeaderValue};
use ou_base_api::router::route_error_answer;
use ou_db_ch::{ReadLimit, Statement};
use serde_json::json;

type Tested = Result<(), Box<dyn std::error::Error>>;

const NODE: &str = include_str!("fixtures/node_canary_gate.json");

/// The versions of the generated rows.
const VERSIONS: [&str; 2] = ["1.4.0", "1.5.0"];

/// The generator of the fixture's rows, the same as in the script that asked Node.
struct Numbers(u32);

impl Numbers {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        u64::from(self.0 >> 8) % limit
    }
}

/// The rows a case's reads answer: as they are written down, or generated from a seed and, for
/// each version, how many buckets there are, the spans of each, the failing of a thousand, three
/// latencies, how far a value strays, a value's unit in thousandths, the exceptions, and the
/// usage of its machines.
fn rows_of(set: &Value) -> Telemetry {
    let listed = |name: &str| set[name].as_array().cloned().unwrap_or_default();
    let Some(seed) = set["seed"].as_u64() else {
        return Telemetry {
            spans: listed("spans"),
            exceptions: listed("exceptions"),
            saturation: vec![Vec::new(), Vec::new()],
        };
    };
    let numbers_of =
        |version: &str| -> Vec<u64> { listed(version).iter().filter_map(Value::as_u64).collect() };
    let cohorts = [numbers_of("baseline"), numbers_of("canary")];
    let mut next = Numbers(seed as u32);
    let mut rows = Telemetry {
        saturation: vec![Vec::new(), Vec::new()],
        ..Telemetry::default()
    };
    let longest = cohorts.iter().map(|of| of[0]).max().unwrap_or(0);
    for bucket in 0..longest {
        for (version, of) in VERSIONS.iter().zip(&cohorts) {
            if bucket >= of[0] {
                continue;
            }
            let spans = of[1] + next.below(10);
            let failed = (spans * of[2] + next.below(1000)) / 1000;
            let mut value = |base: u64| ((base + next.below(of[6] + 1)) * of[7]) as f64 / 1000.0;
            rows.spans.push(json!({
                "cohortVersion": version,
                "spanCount": spans.to_string(),
                "errorSpanCount": failed.to_string(),
                "p50Ms": value(of[3]),
                "p95Ms": value(of[4]),
                "p99Ms": value(of[5]),
            }));
            for (points, unit) in rows.saturation.iter_mut().zip([1, 1000]) {
                points.push(json!({
                    "cohortVersion": version,
                    "metricPointValue": value(of[9] * unit),
                }));
            }
        }
    }
    for (version, of) in VERSIONS.iter().zip(&cohorts) {
        rows.exceptions
            .push(json!({ "cohortVersion": version, "exceptionCount": of[8].to_string() }));
    }
    rows
}

/// A read with its values in it, as the script writes Node's down.
fn rendered(read: &Statement) -> String {
    let mut text = format!("{}{}", read.sql, read_settings().to_sql_clause());
    for (name, value) in &read.params {
        text = text.replace(&format!("{{{name}:Identifier}}"), value);
        let of_type = format!("{{{name}:");
        while let Some(at) = text.find(&of_type) {
            let Some(end) = text[at..].find('}') else {
                break;
            };
            let kind = text[at + of_type.len()..at + end].to_string();
            text.replace_range(at..=at + end, &format!("<{kind} {value}>"));
        }
    }
    // Node names a table without its database.
    text.replace("oneuptime.", "")
}

/// What the gate answers one of the fixture's cases, and the reads it makes for it.
fn ask_gate(node: &Value, case: &Value) -> Result<(u16, Value, Vec<String>), String> {
    let body = match case["body"].as_str() {
        Some(body) => body.to_string(),
        None => {
            let mut question = node["question"].as_object().cloned().unwrap_or_default();
            question.extend(case["ask"].as_object().cloned().unwrap_or_default());
            Value::Object(question).to_string()
        }
    };
    let mut headers = HeaderMap::new();
    let content_type = match case.get("type") {
        None => Some("application/json"),
        Some(said) => said.as_str(),
    };
    if let Some(said) = content_type {
        let said = HeaderValue::from_str(said).map_err(|error| error.to_string())?;
        headers.insert(header::CONTENT_TYPE, said);
    }
    let asker = match case["path"].as_str() {
        Some("evaluate") => Asker::ArgoRollouts,
        Some("flagger") => Asker::Flagger,
        other => return Err(format!("no route is called {other:?}")),
    };
    let text = |name: &str| node[name].as_str().unwrap_or_default();
    let project_id = Uuid::parse_str(text("projectId")).map_err(|error| error.to_string())?;
    let now = text("now")
        .parse::<DateTime<Utc>>()
        .map_err(|error| error.to_string())?;

    let answered = || -> Result<_, DbError> {
        let body = payload::read_body(&headers, body.as_bytes()).map_err(DbError::BadData)?;
        let query = case["query"].as_str().unwrap_or_default();
        let question = Question::read(asker, query, body, now)?;
        question.check_project(project_id)?;
        let service_id = Uuid::parse_str(&question.request.service_id)
            .map_err(|error| DbError::BadData(error.to_string()))?;
        let comparison = question.comparison(project_id, service_id)?;
        let reads = comparison.reads("oneuptime");
        let mut rows = rows_of(&case["rows"]);
        rows.saturation.truncate(reads.saturation.len());
        let (status, answer) = question.answer(&comparison, &rows, now);
        let made = [reads.spans, reads.exceptions]
            .iter()
            .chain(&reads.saturation)
            .map(rendered)
            .collect();
        Ok((status.as_u16(), Value::Object(answer), made))
    };
    Ok(answered().unwrap_or_else(|refusal| {
        let wire = route_error_answer(&refusal, None);
        (wire.status, Value::Object(wire.body), Vec::new())
    }))
}

/// `answer` changed as `patch` says (JSON merge patch, RFC 7396).
fn patched(answer: &Value, patch: &Value) -> Value {
    let (Value::Object(fields), Value::Object(changes)) = (answer, patch) else {
        return patch.clone();
    };
    let mut fields = fields.clone();
    for (name, change) in changes {
        let changed = patched(&fields.remove(name).unwrap_or_default(), change);
        if !changed.is_null() {
            fields.insert(name.clone(), changed);
        }
    }
    Value::Object(fields)
}

/// A scorecard in the short form the fixture has it in, of the metrics too where it has them.
fn in_short(answer: &Value, says_metrics: bool) -> Value {
    let mut short = serde_json::Map::new();
    for name in [
        "decision",
        "verdict",
        "score",
        "rawScore",
        "summary",
        "criticalFailures",
        "insufficientCriticalMetrics",
    ] {
        short.insert(name.to_string(), answer[name].clone());
    }
    let list = |of: &Value, names: &[&str]| -> Value {
        names.iter().map(|name| of[*name].clone()).collect()
    };
    let counts = [
        "total",
        "passed",
        "improved",
        "degraded",
        "insufficientData",
    ];
    short.insert("counts".to_string(), list(&answer["counts"], &counts));
    if says_metrics {
        let metrics = answer["metrics"].as_array().cloned().unwrap_or_default();
        let found = [
            "status",
            "pValue",
            "effectSize",
            "relativeShift",
            "explanation",
        ];
        let metrics = metrics.iter().map(|metric| list(metric, &found)).collect();
        short.insert("metrics".to_string(), metrics);
    }
    Value::Object(short)
}

/// Whether the two say the same, their numbers but for the last digits: the fixture writes twelve
/// of them, and a logarithm may be rounded differently in the last of its own.
fn is_same(ours: &Value, nodes: &Value) -> bool {
    match (ours, nodes) {
        (Value::Number(ours), Value::Number(nodes)) => {
            let (Some(ours), Some(nodes)) = (ours.as_f64(), nodes.as_f64()) else {
                return false;
            };
            (ours - nodes).abs() <= 1e-9 * ours.abs().max(nodes.abs())
        }
        (Value::Array(ours), Value::Array(nodes)) => {
            ours.len() == nodes.len() && ours.iter().zip(nodes).all(|(a, b)| is_same(a, b))
        }
        (Value::Object(ours), Value::Object(nodes)) => {
            ours.len() == nodes.len()
                && ours
                    .iter()
                    .all(|(name, a)| nodes.get(name).is_some_and(|b| is_same(a, b)))
        }
        _ => ours == nodes,
    }
}

/// Every question put to Node's gate has the same answer here: the settings and how they are
/// written, what is refused and in which words, the reads that are made, and every number of the
/// statistics.
#[test]
fn the_gate_answers_every_question_as_nodes_did() -> Tested {
    let node: Value = serde_json::from_str(NODE)?;
    let cases = node["cases"].as_array().ok_or("the fixture has no cases")?;
    assert!(cases.len() > 400, "{} cases", cases.len());
    let usual = &cases[0]["answer"];
    assert_eq!(usual["decision"], "hold");
    let mut differences = Vec::new();
    for case in cases {
        let (status, ours, reads) = ask_gate(&node, case)?;
        let (ours, nodes) = if let Some(refusal) = case.get("error") {
            (ours, json!({ "error": refusal }))
        } else if let Some(answer) = case.get("answer") {
            (ours, answer.clone())
        } else if let Some(differs) = case.get("differs") {
            (ours, patched(usual, differs))
        } else {
            let nodes = &case["scorecard"];
            (
                in_short(&ours, nodes.get("metrics").is_some()),
                nodes.clone(),
            )
        };
        let made_the_reads = case.get("reads").is_none_or(|nodes| *nodes == json!(reads));
        if case["status"] != json!(status) || !is_same(&ours, &nodes) || !made_the_reads {
            differences.push(format!(
                "{case}\n  answers {status} {ours}\n  and not {} {nodes}\n  by {reads:#?}",
                case["status"]
            ));
        }
    }
    assert!(
        differences.is_empty(),
        "{} of {} answers differ from Node's:\n{}",
        differences.len(),
        cases.len(),
        differences.join("\n\n")
    );
    Ok(())
}

/// A read that failed is an error with Node's words and status, whatever the request wants done
/// without data, and never tells what the database said.
#[tokio::test]
async fn a_read_that_fails_is_no_decision() -> Tested {
    let refused = "HTTP 500 Internal Server Error: Code: 60. DB::Exception: Unknown table";
    let too_large = "This query would read more rows than one query may read. Try a shorter time range or more specific filters.";
    let cases = [
        (
            ClickHouseError::Timeout(refused.to_string()),
            504,
            "This query took longer than 30 seconds and was stopped before it finished. Try a shorter time range or more specific filters.",
            None,
        ),
        (
            ClickHouseError::TooLarge {
                limit: ReadLimit::Rows,
                message: too_large.to_string(),
            },
            400,
            too_large,
            None,
        ),
        (
            ClickHouseError::Away("error sending request: Connection refused".to_string()),
            503,
            "Telemetry storage is not answering right now. Try again in a few seconds.",
            Some("10"),
        ),
    ];
    for (error, status, message, retry_after) in cases {
        let answer = unread(&error, None);
        assert_eq!(answer.status().as_u16(), status);
        let after = answer.headers().get(header::RETRY_AFTER);
        assert_eq!(
            after.map(HeaderValue::as_bytes),
            retry_after.map(str::as_bytes)
        );
        let body = axum::body::to_bytes(answer.into_body(), 10_000).await?;
        assert_eq!(
            serde_json::from_slice::<Value>(&body)?,
            json!({ "error": message })
        );
    }

    let answer = unread(&ClickHouseError::Http(refused.to_string()), Some("5f0c"));
    assert_eq!(answer.status().as_u16(), 500);
    let body = axum::body::to_bytes(answer.into_body(), 10_000).await?;
    let said = String::from_utf8(body.to_vec())?;
    assert!(said.contains("error"), "{said}");
    assert!(!said.contains("table") && !said.contains("Code"), "{said}");
    Ok(())
}
