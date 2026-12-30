//! What a project's list of metrics says of the metric that a recording rule writes (Node's
//! `LogRecordingRuleMetric.buildMetricType` and the rule jobs' `buildOutputMetricType`).

use super::recording_rules::{groups_of_log_rule, RecordingRuleJobRow, RecordingRuleSource};
use crate::executors::support::ExecutorDeps;
use ou_telemetry::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use serde_json::Value;

/// Lists the metric that `rule` has written points of, with its unit and what it is. What the list
/// says already is corrected when the rule was changed since.
pub(super) async fn list_written_metric(
    deps: &ExecutorDeps,
    rule: &RecordingRuleJobRow,
    definition: &Value,
    unit: Option<String>,
) {
    let metric = MetricTypeEntry {
        name: rule.output_name.trim().to_string(),
        description: Some(description_of(rule, definition)),
        unit,
        ..MetricTypeEntry::default()
    };
    index_metric_name_service_name_map(
        &deps.pool,
        &deps.service,
        deps.valkey.as_deref(),
        &rule.project_id.to_string(),
        &[metric],
    )
    .await;
}

/// What was written about the rule, or else which rule writes the metric.
fn description_of(rule: &RecordingRuleJobRow, definition: &Value) -> String {
    let written = rule.description.as_deref().unwrap_or_default().trim();
    if !written.is_empty() {
        return written.to_string();
    }
    let name = match rule.name.trim() {
        "" => rule.output_name.trim(),
        name => name,
    };
    let (kind, from) = match rule.source {
        RecordingRuleSource::Logs => {
            let computed = computed_from_logs(definition);
            ("log", format!(" from the logs it matches: {computed}"))
        }
        RecordingRuleSource::Metrics => ("metric", String::new()),
        RecordingRuleSource::Traces => ("trace", String::new()),
    };
    format!("Written every minute by the {kind} recording rule \"{name}\"{from}.")
}

/// What a log rule computes, such as `count` or `p95(duration_ms) by host` (Node's
/// `LogRecordingRuleDefinitionUtil.describe`).
fn computed_from_logs(definition: &Value) -> String {
    let text = |field: &str| definition.get(field).and_then(Value::as_str).map(str::trim);
    let mut computed = text("aggregationType").unwrap_or("Count").to_lowercase();
    if computed != "count" {
        let attribute = text("valueAttribute").unwrap_or_default();
        computed = format!("{computed}({attribute})");
    }
    let groups = groups_of_log_rule(definition);
    if groups.is_empty() {
        computed
    } else {
        format!("{computed} by {}", groups.join(", "))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn description(
        source: RecordingRuleSource,
        (name, description): (&str, Option<&str>),
        definition: Value,
    ) -> String {
        let rule = RecordingRuleJobRow {
            source,
            rule_id: Uuid::nil(),
            project_id: Uuid::nil(),
            name: name.to_string(),
            description: description.map(ToString::to_string),
            output_name: "derived.requests".to_string(),
            prev_until: None,
            def: None,
        };
        description_of(&rule, &definition)
    }

    #[test]
    fn a_metric_says_what_was_written_about_its_rule_or_which_rule_writes_it() {
        use RecordingRuleSource::{Logs, Metrics, Traces};
        for (source, sentence) in [
            (
                Logs,
                "Written every minute by the log recording rule \"Requests\" from the logs it matches: count.",
            ),
            (
                Metrics,
                "Written every minute by the metric recording rule \"Requests\".",
            ),
            (
                Traces,
                "Written every minute by the trace recording rule \"Requests\".",
            ),
        ] {
            for nothing in [None, Some(""), Some("  ")] {
                let said = description(source, (" Requests ", nothing), json!({}));
                assert_eq!(said, sentence);
            }
            let written = Some(" Requests of the shop. ");
            let said = description(source, ("Requests", written), json!({}));
            assert_eq!(said, "Requests of the shop.");
        }
        let said = description(Metrics, (" ", None), json!({}));
        assert!(said.ends_with("rule \"derived.requests\"."), "{said}");
    }

    #[test]
    fn a_log_rule_says_what_it_computes() {
        for (definition, computed) in [
            (json!({ "aggregationType": "Count" }), "count"),
            (
                json!({ "aggregationType": "Count", "groupByAttributes": ["host", " ", "region"] }),
                "count by host, region",
            ),
            (
                json!({ "aggregationType": "P95", "valueAttribute": " duration_ms " }),
                "p95(duration_ms)",
            ),
            (
                json!({
                    "aggregationType": "Sum", "valueAttribute": "bytes",
                    "groupByAttributes": ["host"],
                }),
                "sum(bytes) by host",
            ),
        ] {
            assert_eq!(computed_from_logs(&definition), computed);
        }
    }
}
