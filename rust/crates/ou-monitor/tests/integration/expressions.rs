//! JavaScript Expression filters over what an API, a sender and a database answer: a value that
//! came as a text of a number, `true`, `false` or `null` counts as that where it stands without
//! quotes, as on Node (issue #17215).

use ou_monitor::js_expression::{evaluate_javascript_expression, NotEvaluated};
#[cfg(target_os = "linux")]
use serde_json::json;
use serde_json::Value;
use std::error::Error;
#[cfg(target_os = "linux")]
use std::sync::Arc;
#[cfg(target_os = "linux")]
use tokio::task::JoinSet;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// What is said of an expression that is met, and nothing of one that is not.
pub(crate) async fn evaluated(
    monitor_type: &str,
    check: &Value,
    expression: &str,
    include_values: bool,
) -> Result<Option<String>, NotEvaluated> {
    let project = Uuid::nil();
    evaluate_javascript_expression(project, monitor_type, check, expression, include_values).await
}

/// What Node's `MonitorCriteriaEvaluator` says of these expressions on these checks: null where
/// the filter is not met, else what its sentence says after "evaluated to true.".
const NODE_ANSWERS: &str = include_str!("../fixtures/node_expression_answers.json");

/// The expressions that are met here and not on Node, and the other way round, on purpose. Those
/// on an API's check say `responseBody` where these say `requestBody`.
const MET_ON_ONE_ONLY: [(&str, bool); 39] = [
    // A text without quotes is that text (#16105). On Node it is code, and hardly ever any.
    (r#"{{requestBody.status}} === "degraded""#, true),
    (r#"{{requestBody.status}} !== "ok""#, true),
    ("{{requestBody.empty}} === ''", true),
    ("{{requestBody}} === 'ERROR 42'", true),
    ("{{requestBody.TRUE}}", true),
    ("{{requestBody.True}}", true),
    ("{{requestBody.blank}}", true),
    ("{{requestBody.call}}", true),
    ("{{requestBody.ip}}", true),
    ("{{requestBody.minus_minus}}", true),
    ("{{requestBody.two}}", true),
    ("{{requestBody.unit}}", true),
    // So is one that is code: `- 5`, `-0x10`, `(1)`, `1_000` and `1,000`, which JavaScript reads
    // as 1 and then 0.
    ("{{requestBody.minus_spaced}} === -5", false),
    ("{{requestBody.hex_minus}} === -16", false),
    ("{{requestBody.paren}} === 1", false),
    ("{{requestBody.separated}} === 1000", false),
    ("{{requestBody.thousands}} === 1", false),
    ("typeof {{requestBody.minus_spaced}} === 'number'", false),
    ("typeof {{requestBody.hex_minus}} === 'number'", false),
    ("typeof {{requestBody.paren}} === 'number'", false),
    ("typeof {{requestBody.separated}} === 'number'", false),
    ("typeof {{requestBody.thousands}} === 'number'", false),
    // `010` is ten. Old JavaScript, which Node runs these in, reads it as eight.
    ("{{requestBody.octal}} === 10", true),
    // Five minus minus four is nine. On Node, `5--4` is no JavaScript.
    ("5-{{requestBody.neg}} === 9", true),
    // Quotes, line breaks and backslashes of a value stay part of it inside quotes.
    (r#""{{requestBody.quote}}".length === 8"#, true),
    (r#""{{requestBody.line}}".includes("two")"#, true),
    ("'{{requestBody.text}}'.includes('down')", true),
    ("'{{requestBody.back}}'.length === 3", true),
    ("'{{requestBody.list}}'.includes('30')", true),
    ("JSON.parse('{{requestBody.list}}').length === 3", true),
    ("'{{requestBody}}'.includes('degraded')", true),
    ("`{{requestBody.tick}}`.length === 3", true),
    ("`{{requestBody.dollar}}`.includes('5')", true),
    // A value can be named without braces, and a comment can end an expression.
    ("requestBody.count === 3", true),
    ("requestBody.status === 'degraded'", true),
    ("responseStatusCode === 200", true),
    ("typeof requestBody === 'object'", true),
    ("typeof requestBody === 'undefined'", false),
    ("{{requestBody.count}} > 2 // comment", true),
];

/// A sentence up to the first value that has names of its own: they are kept in the order of the
/// alphabet here, and as they were sent on Node. A body that is the text of a number is one here.
fn up_to_an_object(sentence: &str) -> String {
    let objects_at = sentence.find("= {").unwrap_or(sentence.len());
    sentence[..objects_at].replace(r#"requestBody = "42""#, "requestBody = 42")
}

#[tokio::test]
async fn an_expression_is_met_where_node_meets_it() -> TestResult {
    let checks: Vec<Value> = serde_json::from_str(NODE_ANSWERS)?;
    let mut differences = Vec::new();
    let mut met_on_one_only = Vec::new();
    for one in &checks {
        let monitor_type = one["monitorType"].as_str().ok_or("a type")?;
        for (expression, answer) in one["answers"].as_object().ok_or("answers")? {
            let node = answer.as_str().map(|values| {
                format!("JavaScript Expression - {expression} - evaluated to true.{values}")
            });
            let rust = evaluated(monitor_type, &one["check"], expression, true).await?;
            let is_the_same = match (&node, &rust) {
                (Some(node), Some(rust)) => up_to_an_object(node) == up_to_an_object(rust),
                (None, None) => true,
                _ => {
                    let written = expression.replace("responseBody", "requestBody");
                    let known = (written.as_str(), rust.is_some());
                    met_on_one_only.push(written.clone());
                    MET_ON_ONE_ONLY.contains(&known)
                }
            };
            if !is_the_same {
                differences.push(format!(
                    "{}: {expression:?}\n  Node {node:?}\n  Rust {rust:?}",
                    one["name"]
                ));
            }
        }
    }
    assert!(differences.is_empty(), "{}", differences.join("\n"));
    for (expression, _) in MET_ON_ONE_ONLY {
        let is_asked = met_on_one_only.iter().any(|one| one == expression);
        assert!(is_asked, "{expression} is met on both, or on none");
    }
    Ok(())
}

/// What a body takes as values, it takes while they are read and no longer.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_values_of_a_body_are_let_go_before_the_script_runs() -> TestResult {
    let body = format!("[{}]", vec![r#"{"a":1}"#; 150_000].join(","));
    let check = Arc::new(json!({ "responseBody": body }));
    let before = ou_testkit::most_memory_kb()?;
    let mut filters = JoinSet::new();
    for _ in 0..20 {
        let check = Arc::clone(&check);
        filters.spawn(async move {
            let expression = "{{responseBody.length}} === 150000 && (await sleep(500), true)";
            evaluated("API", &check, expression, true).await
        });
    }
    while let Some(met) = filters.join_next().await {
        let sentence = met??.unwrap_or_default();
        assert!(
            sentence.ends_with("responseBody.length = 150000."),
            "{sentence}"
        );
    }
    let grown = ou_testkit::most_memory_kb()? - before;
    assert!(grown < 200_000, "{grown} kB");
    Ok(())
}
