//! PostgreSQL read tool handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agentic::ToolExecutionOutcome;
use serde_json::Value;

impl PgClickHouseToolExecutor {
    /// `who_is_told` and `get_setup_health`: who a monitor tells when it goes down, and the
    /// project's Setup Health, read as the viewer when `viewer_resource_access` is set, or as
    /// OneUptime for autonomous runs ([`crate::incidents_tool_reads`]).
    pub(super) async fn tool_incidents_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = self
            .viewer_resource_access
            .as_ref()
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| {
                crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id)
            });
        crate::incidents_tool_reads::run(
            self.incidents_tool_reader.clone(),
            self.caller.project_id,
            &props,
            tool_name,
            args,
        )
        .await
        .unwrap_or_else(|| Err(crate::incidents_tool_reads::NOT_READ_HERE.to_string()))
    }

    /// `list_code_repositories`: those whose code the tools may read, as whoever reads here may.
    pub(super) async fn tool_list_code_repositories(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let (own, props) = self.pg_reader();
        // The credentials of a repository's connection are read with the server's key, which the
        // readers have.
        let readers = self.repository_readers();
        let service = readers.as_ref().map_or(&own, |readers| readers.service());
        let project_id = self.caller.project_id;
        let args = args.as_object().cloned().unwrap_or_default();
        let allowance = &self.code_repositories;
        crate::code_reads::list_code_repositories(service, project_id, &props, allowance, &args)
            .await
            .map(crate::code_reads::CodeReadOutput::into_outcome)
            .map_err(|error| error.to_string())
    }

    /// `find_code_for_exception`, `search_code`, and `read_code_file`, reading connected code
    /// repositories as the viewer when `viewer_resource_access` is set, or as OneUptime for
    /// autonomous runs ([`crate::code_reads`]), of those the run's AI rules name.
    pub(super) async fn tool_code_read(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let props = self
            .viewer_resource_access
            .as_ref()
            .map(|(_, p)| p.clone())
            .unwrap_or_else(|| {
                crate::incidents_tool_reads::props_of_oneuptime(self.caller.project_id)
            });
        let map = args.as_object().cloned().unwrap_or_default();
        crate::code_reads::run(
            self.repository_readers(),
            self.caller.project_id,
            &props,
            tool_name,
            &map,
        )
        .await
        .unwrap_or_else(|| Err(crate::code_reads::NO_CODE_READERS_MESSAGE.to_string()))
    }

    /// What a workflow can be made of (`crate::setup_actions::workflow`): the project's custom
    /// fields are read as the writer's props, and left out with no writer.
    pub(super) async fn tool_find_workflow_components(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let ctx = self.writer_context();
        let arguments = args.as_object().cloned().unwrap_or_default();
        let read =
            crate::setup_actions::workflow::find_workflow_components(&arguments, ctx.as_ref())
                .await?;
        Ok(ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
            details: None,
        })
    }

    /// Whether a draft can be saved, and what the Builder would say of it
    /// (`crate::setup_actions::workflow`). It changes nothing.
    pub(super) fn tool_check_workflow_draft(args: &Value) -> ToolExecutionOutcome {
        let arguments = args.as_object().cloned().unwrap_or_default();
        let read = crate::setup_actions::workflow::check_workflow_draft_text(&arguments);
        ToolExecutionOutcome {
            success: true,
            text: read.text,
            row_count: Some(read.row_count),
            error_message: None,
            details: None,
        }
    }
}
