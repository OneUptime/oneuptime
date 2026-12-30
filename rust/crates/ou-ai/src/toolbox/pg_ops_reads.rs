//! `query_workflows` on [`PgClickHouseToolExecutor`]: the project's workflows and how they ran, for
//! whom [`PgClickHouseToolExecutor::pg_reader`] reads.

use serde_json::Value;

use super::action_tools::format_db_error;
use super::*;
use crate::agentic::ToolExecutionOutcome;
use crate::workflow_reads::{query_workflows, WorkflowReader, QUERY_WORKFLOWS};

impl PgClickHouseToolExecutor {
    /// `query_workflows` ([`crate::workflow_reads`]).
    pub(super) async fn tool_query_workflows(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (service, props) = self.pg_reader();
        let reader = WorkflowReader {
            project_id: self.caller.project_id,
            service: &service,
            props: &props,
        };
        let args = args.as_object().cloned().unwrap_or_default();
        let read = query_workflows(&reader, &args)
            .await
            .map_err(|e| format_db_error(QUERY_WORKFLOWS, e))?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
            details: Some(read.details),
        })
    }
}
