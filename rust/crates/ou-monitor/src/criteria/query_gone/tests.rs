use super::*;
use crate::criteria::{judge_step_async, JudgedMonitor, StepVerdict};
use crate::evaluation_summary::MonitorEvaluationSummary;
use chrono::Utc;
use serde_json::json;
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// A criteria that is met when each of the queries it names is above 50.
fn above_fifty(name: &str, queries: &[&str]) -> Value {
    let conditions: Vec<Value> = queries
        .iter()
        .map(|query| {
            json!({
                "checkOn": "Metric Value", "filterType": "Greater Than", "value": 50,
                "metricMonitorOptions": {
                    "metricAlias": query, "metricAggregationType": "Any Value",
                },
            })
        })
        .collect();
    json!({
        "id": name, "name": name, "filterCondition": "All", "changeMonitorStatus": true,
        "monitorStatusId": "offline", "filters": conditions,
    })
}

/// What a check of the queries a and c found: 70 and 10.
fn check() -> Value {
    let query = |name: &str| {
        json!({
            "metricAliasData": { "metricVariable": name },
            "metricQueryData": { "filterData": { "metricName": format!("http.{name}") } },
        })
    };
    let found = |value: f64| json!({ "data": [{ "value": value }] });
    json!({
        "metricViewConfig": { "queryConfigs": [query("a"), query("c")], "formulaConfigs": [] },
        "metricResult": [found(70.0), found(10.0)],
    })
}

async fn judge(
    monitor_type: &str,
    criteria: &[Value],
    check: &Value,
) -> TestResult<(StepVerdict, MonitorEvaluationSummary)> {
    let instances: Vec<Value> = criteria.iter().map(|one| json!({ "value": one })).collect();
    let step = json!({
        "id": "step",
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": instances } },
    });
    let steps = json!({ "value": {
        "defaultMonitorStatusId": "online",
        "monitorStepsInstanceArray": [{ "value": step }],
    } });
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type,
            now: Utc::now(),
        },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: Some("* * * * *"),
        monitor_steps: &steps,
        keep_response_content: false,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let step = step.as_object().ok_or("a step")?;
    Ok(judge_step_async(&ctx, step, check).await?)
}

/// What the log says of queries that are gone: about which criteria, and in which words.
fn said(summary: &MonitorEvaluationSummary) -> TestResult<Vec<(String, String)>> {
    let mut said = Vec::new();
    for event in &summary.events {
        let event = serde_json::to_value(event)?;
        if event["type"] == "query-gone" {
            assert_eq!(event["title"], "A condition names a query that is gone");
            let text = |key: &str| event[key].as_str().unwrap_or_default().to_string();
            said.push((text("relatedCriteriaId"), text("message")));
        }
    }
    Ok(said)
}

/// The words for a condition of `criteria` that names `query`.
fn words(criteria: &str, query: &str) -> (String, String) {
    let text = format!(
        "Criteria \"{criteria}\" compares \"{query}\", but the monitor has no query or formula \
         of that name. It is judged by \"a\" instead. Edit the criteria and choose what it \
         compares."
    );
    (criteria.to_string(), text)
}

#[tokio::test]
async fn a_condition_whose_query_is_gone_is_judged_by_the_first_one_and_says_so() -> TestResult {
    let mut off = above_fifty("Off", &["b"]);
    off["isEnabled"] = json!(false);
    let gone = above_fifty("Too slow", &["b"]);
    for (criteria, met, expected) in [
        (vec![off, gone], true, vec![words("Too slow", "b")]),
        // It is said once for each name, and of a criteria that is not met too.
        (
            vec![above_fifty("Too slow", &["$b", "c", "B", "d"])],
            false,
            vec![words("Too slow", "b"), words("Too slow", "d")],
        ),
        (vec![above_fifty("Too slow", &["a"])], true, vec![]),
        (vec![above_fifty("Too slow", &["$A"])], true, vec![]),
        // One that names none is about the first.
        (vec![above_fifty("Too slow", &[""])], true, vec![]),
        (vec![above_fifty("Too slow", &["c"])], false, vec![]),
    ] {
        for monitor_type in ["Metrics", "Host"] {
            let (verdict, summary) = judge(monitor_type, &criteria, &check()).await?;
            assert_eq!(!verdict.met.is_empty(), met, "{monitor_type} {criteria:?}");
            assert_eq!(said(&summary)?, expected, "{monitor_type} {criteria:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn every_series_is_judged_by_the_first_query_and_it_is_said_once() -> TestResult {
    let mut check = check();
    let series = |host: &str, value: f64| {
        let found = |value: f64| json!({ "data": [{ "value": value }] });
        json!({
            "fingerprint": host, "labels": { "host": host },
            "aggregatedResults": [found(value), found(10.0)],
        })
    };
    check["seriesBreakdown"] = json!([series("web-1", 70.0), series("web-2", 90.0)]);
    let criteria = [above_fifty("Too slow", &["b"])];
    let (verdict, summary) = judge("Metrics", &criteria, &check).await?;
    assert_eq!(verdict.series_matches.len(), 2);
    assert_eq!(said(&summary)?, [words("Too slow", "b")]);
    // The table of the series shows what was compared.
    let table = serde_json::to_value(&summary)?;
    let rows = table["series"]["rows"].as_array().ok_or("no rows")?;
    let shown: Vec<&Value> = rows.iter().map(|row| &row["value"]).collect();
    assert!(
        shown.contains(&&json!(70.0)) && shown.contains(&&json!(90.0)),
        "{table}"
    );
    Ok(())
}

/// A PromQL expression is the one thing its criteria compare.
#[tokio::test]
async fn nothing_is_said_of_a_promql_monitor() -> TestResult {
    let mut check = check();
    check["metricViewConfig"]["queryConfigs"][0]["id"] = json!("promql");
    let criteria = [above_fifty("Too slow", &["b"])];
    let (verdict, summary) = judge("Metrics", &criteria, &check).await?;
    assert!(!verdict.met.is_empty());
    let said = said(&summary)?;
    assert!(said.is_empty(), "{said:?}");
    Ok(())
}
