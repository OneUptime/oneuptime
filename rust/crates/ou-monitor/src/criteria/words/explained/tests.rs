//! What the evaluation log says of a filter whose judge had no words for it.

use crate::criteria::async_eval::explain_filter;
use crate::criteria::{AsyncJudgeContext, JudgedMonitor};
use crate::evaluation_summary::MonitorEvaluationFilterResult;
use chrono::Utc;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

/// What the log says of `filter`, which is met by `check` and of which its judge said `said`.
fn told_of_a_met_filter(
    filter: &Value,
    check: &Value,
    said: &str,
) -> Result<MonitorEvaluationFilterResult, Box<dyn Error>> {
    let no_steps = json!({});
    let ctx = AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Metrics",
            now: Utc::now(),
        },
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &no_steps,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    let mut told = MonitorEvaluationFilterResult {
        check_on: String::new(),
        filter_type: String::new(),
        value: None,
        met: true,
        message: said.to_string(),
        message_sentence: None,
    };
    let filter = filter.as_object().ok_or("a filter")?;
    explain_filter(&ctx, check, filter, &mut told);
    Ok(told)
}

#[test]
fn a_met_filter_without_words_of_its_own_says_that_its_condition_is_met(
) -> Result<(), Box<dyn Error>> {
    let above = json!({ "checkOn": "Metric Value", "filterType": "Greater Than", "value": "5" });
    let of_a_pod = json!({ "seriesLabels": { "k8s.pod.name": "web-1" } });
    for (filter, check, said, message) in [
        (
            &above,
            &json!({}),
            "",
            "Metric Value Greater Than 5 condition met.",
        ),
        // It names the series that it is about, as every other text does.
        (
            &above,
            &of_a_pod,
            "",
            "Pod: web-1 - Metric Value Greater Than 5 condition met.",
        ),
        (
            &above,
            &json!({}),
            "Metric Value was 9, above the 5 threshold.",
            "Metric Value was 9, above the 5 threshold.",
        ),
        // It has no name to go by.
        (&json!({}), &json!({}), "", "Condition met."),
    ] {
        let told = told_of_a_met_filter(filter, check, said)?;
        assert_eq!(told.message, message);
        // What the server words by itself, the dashboard words in each reader's language.
        let is_worded = said.is_empty() && message != "Condition met.";
        let english = told.message_sentence.map(|sentence| sentence.english());
        assert_eq!(english.as_deref(), is_worded.then_some(message));
    }
    Ok(())
}
