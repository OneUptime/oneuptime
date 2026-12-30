//! The two reads that stand beside Data Security's actions: the rule drafted from a sentence, and
//! what OneUptime AI proposes. The code behind the buttons answers them too
//! ([`crate::data_security_actions`]).

use serde_json::Value;

use super::PgClickHouseToolExecutor;
use crate::agentic::{ReadDetails, ToolExecutionOutcome};
use crate::data_security_actions::{data_security_buttons, PressedBy, NOT_SERVED};
use crate::setup_actions::ActionFailure;

impl PgClickHouseToolExecutor {
    /// Answers `tool` as the person the tools run for.
    pub(super) async fn tool_data_security_read(
        &self,
        tool: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let Some(buttons) = data_security_buttons() else {
            return Err(NOT_SERVED.to_string());
        };
        let (service, props) = self.pg_reader();
        let by = PressedBy {
            project_id: self.caller.project_id,
            props: &props,
            service: &service,
            pool: &self.pool,
        };
        let arguments = args.as_object().cloned().unwrap_or_default();
        match buttons.run(tool, &arguments, by).await {
            Ok(answer) => Ok(ToolExecutionOutcome {
                success: true,
                text: answer.text_for_llm,
                row_count: Some(answer.row_count),
                error_message: None,
                details: Some(ReadDetails::of(answer.citation, answer.citation_target)),
            }),
            Err(
                ActionFailure::BadData(message)
                | ActionFailure::NotAuthorized(message)
                | ActionFailure::PaymentRequired(message)
                | ActionFailure::Conflict(message)
                | ActionFailure::Failed(message),
            ) => Err(message),
        }
    }
}
