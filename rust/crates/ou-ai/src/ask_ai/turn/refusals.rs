//! The calls of a turn that come to nothing: a read the person may not use, which is answered
//! with why before anything is read, and the activity line of any call that failed.

use std::time::Instant;

use serde_json::{json, Map, Value};

use crate::agentic::ToolExecutionOutcome;

use super::super::store::RunEvent;
use super::super::tools::refused_read;
use super::TurnTools;

impl TurnTools {
    /// The answer of a read the person may not use with `arguments`, said on the run's activity
    /// too; `None` when they may use it, and for any other tool.
    pub(super) async fn refuse_read(
        &self,
        tool_name: &str,
        arguments: &Map<String, Value>,
        started: Instant,
    ) -> Option<ToolExecutionOutcome> {
        let request = &self.turn.request;
        let (refused, refusal) =
            refused_read(&request.props, request.project_id, tool_name, arguments)?;
        let summary = json!({
            "durationInMs": u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            "errorMessage": refused.error_message,
            "refusal": refusal.as_str(),
        });
        self.record_failure(tool_name, Value::Object(arguments.clone()), summary)
            .await;
        Some(refused)
    }

    /// Ends the activity line of a call that came to nothing with `summary`, which says why.
    pub(super) async fn record_failure(
        &self,
        tool_name: &str,
        tool_arguments: Value,
        summary: Value,
    ) {
        self.turn
            .emit(RunEvent {
                event_type: "ToolCallFailed",
                tool_name: Some(tool_name.to_string()),
                tool_arguments: Some(tool_arguments),
                result_summary: Some(summary),
                ..RunEvent::default()
            })
            .await;
        self.turn.keep_alive().await;
    }
}
