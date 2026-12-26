use super::*;
use crate::monitor_template_change::{within_criteria_change, CriteriaReplacedBecause};
use serde_json::json;

/// A query or formula of this name.
fn named(name: &str) -> Value {
    json!({ "metricAliasData": { "metricVariable": name } })
}

/// The settings of a step that has these queries, and these formulas.
fn view(queries: &[&str], formulas: &[&str]) -> Value {
    let all = |names: &[&str]| names.iter().copied().map(named).collect::<Vec<Value>>();
    json!({ "queryConfigs": all(queries), "formulaConfigs": all(formulas) })
}

/// A condition that compares what `name` names with `value`.
fn compares(name: Value, value: Value) -> Value {
    json!({
        "checkOn": "Metric Value", "filterType": "Greater Than", "value": value,
        "metricMonitorOptions": { "metricAlias": name, "metricAggregationType": "Average" },
    })
}

/// The steps of a Metrics monitor: one that reads `view`, with a criteria for each list of
/// conditions.
fn steps(view: &Value, criteria: &[Value]) -> Value {
    let criteria: Vec<Value> = criteria
        .iter()
        .map(|settings| json!({ "_type": "MonitorCriteriaInstance", "value": settings }))
        .collect();
    json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": {
            "metricMonitor": { "metricViewConfig": view },
            "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": criteria,
            } },
        } },
    ] } })
}

/// Steps with the queries a and c and one criteria of these conditions.
fn with_conditions(conditions: &[Value]) -> Value {
    let criteria = json!({ "name": "Too slow", "filters": conditions });
    steps(&view(&["a", "c"], &[]), &[criteria])
}

const METRICS: Option<&str> = Some("Metrics");
const REFUSED: &str = "Criteria \"Too slow\" compares \"b\", but its step has no query or formula of that name. Choose \"a\" or \"c\".";

#[test]
fn a_condition_names_a_query_or_a_formula_of_its_step() {
    let view = view(&["a", "$c"], &["Ratio"]);
    for (name, unknown) in [
        (json!("a"), None),
        (json!("C"), None),
        (json!(" $ratio "), None),
        // It is about the first query then.
        (json!(""), None),
        (json!(null), None),
        (json!("b"), Some("b")),
        (json!(" $b"), Some("b")),
    ] {
        let condition = compares(name.clone(), json!(5));
        let found = condition
            .as_object()
            .and_then(|one| unknown_query(&view, one));
        let found = found.map(|query| (query.name, query.judged_by, query.known));
        let known = || ["a", "c", "Ratio"].map(str::to_string).to_vec();
        let expected = unknown.map(|name| (name.to_string(), "a".to_string(), known()));
        assert_eq!(found, expected, "{name}");
    }
}

#[test]
fn only_a_condition_on_a_metric_is_about_a_query() {
    let mut of_time = compares(json!("b"), json!(5));
    of_time["checkOn"] = json!("Response Time (in ms)");
    for (view, condition) in [
        (view(&["a"], &[]), of_time),
        // Nothing to judge it by, or nothing that has a name.
        (view(&[], &[]), compares(json!("b"), json!(5))),
        (view(&["", "c"], &[]), compares(json!("b"), json!(5))),
        // What a PromQL expression found is stored under a name of its own.
        (
            json!({ "queryConfigs": [{ "id": "promql", "metricAliasData": { "metricVariable": "a" } }] }),
            compares(json!("b"), json!(5)),
        ),
    ] {
        let found = condition
            .as_object()
            .and_then(|one| unknown_query(&view, one));
        assert_eq!(found, None, "{view} {condition}");
    }
}

#[test]
fn every_criteria_and_what_it_recovers_by_is_looked_at() {
    let criteria = [
        json!({ "name": " Slow ", "filters": [compares(json!("a"), json!(5))],
            "recoveryFilters": [compares(json!("b"), json!(2))] }),
        json!({ "isEnabled": false, "filters": [compares(json!("d"), json!(5))] }),
    ];
    let found = |monitor_type, steps: &Value| -> Vec<(String, bool, String)> {
        let found = conditions_without_query(monitor_type, steps).into_iter();
        found
            .map(|one| (one.criteria, one.is_on, one.query.name))
            .collect()
    };
    let mut written = steps(&view(&["a"], &[]), &criteria);
    let expected = vec![
        ("Slow".to_string(), true, "b".to_string()),
        (String::new(), false, "d".to_string()),
    ];
    assert_eq!(found(METRICS, &written), expected);
    // The step has none of the settings of another type.
    assert!(found(Some("Host"), &written).is_empty());
    assert!(found(None, &written).is_empty());

    let step = "/value/monitorStepsInstanceArray/0/value";
    if let Some(step) = written.pointer_mut(step) {
        step["metricMonitor"]["queryLanguage"] = json!("PromQL");
    }
    assert!(found(METRICS, &written).is_empty());
}

#[test]
fn what_is_stored_already_is_saved_again_and_nothing_else() {
    let gone = || compares(json!("b"), json!(5));
    let stored = with_conditions(&[gone()]);
    let first = || json!({ "name": "Slow for some", "filters": [compares(json!("a"), json!(9))] });
    let second = |name: &str| json!({ "name": name, "filters": [gone()] });
    let mut described = gone();
    described["evaluateOverTime"] = Value::Null;
    for (written, held, refusal) in [
        // Another criteria is added before it, and it has another name.
        (
            steps(&view(&["a", "c"], &[]), &[first(), second("Slow for most")]),
            Some(&stored),
            None,
        ),
        // A client writes the number as text, or a setting it does not know as null.
        (
            with_conditions(&[compares(json!("b"), json!("5"))]),
            Some(&stored),
            None,
        ),
        (with_conditions(&[described]), Some(&stored), None),
        (with_conditions(&[gone()]), None, Some(REFUSED)),
        (
            with_conditions(&[gone(), compares(json!("b"), json!(6))]),
            Some(&stored),
            Some(REFUSED),
        ),
        // Its query is deleted by this write.
        (
            with_conditions(&[gone()]),
            Some(&steps(&view(&["a", "b", "c"], &[]), &[second("Too slow")])),
            Some(REFUSED),
        ),
        // It would be judged by another query from now on.
        (
            with_conditions(&[gone()]),
            Some(&steps(&view(&["d", "a"], &[]), &[second("Too slow")])),
            Some(REFUSED),
        ),
    ] {
        let held: Vec<&Value> = held.into_iter().collect();
        let found = problem(METRICS, &written, &held);
        assert_eq!(found.as_deref(), refusal, "{written} over {held:?}");
    }
}

#[tokio::test]
async fn only_what_somebody_writes_is_refused() {
    let person = InteractionProps::public();
    assert!(is_asked(&person));
    assert!(!is_asked(&InteractionProps::root()));
    // The criteria of a template meet a monitor that keeps queries of its own.
    let because = CriteriaReplacedBecause::LinkedToTemplate;
    let write = async { is_asked(&person) };
    let (is_asked_within, _) = within_criteria_change(because, "Core switches", write).await;
    assert!(!is_asked_within);
}
