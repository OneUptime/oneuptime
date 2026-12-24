//! PostgreSQL read tool handlers on [`PgClickHouseToolExecutor`].

use super::*;
use crate::agentic::ToolExecutionOutcome;
use serde_json::Value;

impl PgClickHouseToolExecutor {
    /// `lookup_context`: the project's services, its metrics' names or a signal's attribute keys,
    /// as `type` asks ([`crate::lookup_context`]), held to any viewer RBAC, telemetry scopes, and
    /// company AI chat privacy on this executor.
    pub(super) async fn tool_lookup_context(
        &self,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let viewer = self
            .viewer_resource_access
            .as_ref()
            .map(|(service, props)| (service.as_ref(), props));
        crate::lookup_context::lookup_context(
            &self.pool,
            self.clickhouse.as_deref(),
            self.caller.project_id,
            args,
            crate::lookup_context::LookupContextAccess {
                viewer,
                telemetry_scopes: self.telemetry_scopes.as_ref(),
                reads_company_ai_chats: self.reads_company_ai_chats,
            },
        )
        .await
    }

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
