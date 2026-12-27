//! A check judged against a monitor's step as the server judges it, with nothing to look back on:
//! no earlier checks, and no criteria in effect.

use ou_monitor::criteria::{
    judge_step_async, AsyncJudgeContext, JudgedMonitor, NotJudged, StepVerdict,
};
use ou_monitor::evaluation_summary::MonitorEvaluationSummary;
use serde_json::{Map, Value};
use uuid::Uuid;

/// What the step's criteria make of `check`, and what the monitor's log says of it.
pub async fn judge_step(
    monitor: JudgedMonitor<'_>,
    step: &Map<String, Value>,
    check: &Value,
) -> Result<(StepVerdict, MonitorEvaluationSummary), NotJudged> {
    let context = AsyncJudgeContext {
        monitor,
        project_id: Uuid::nil(),
        monitor_id: Uuid::nil(),
        probe_id: None,
        monitoring_interval: None,
        monitor_steps: &Value::Null,
        keep_response_content: true,
        series_reader: None,
        criteria_in_effect: None,
        receiving_coverage: None,
    };
    judge_step_async(&context, step, check).await
}
