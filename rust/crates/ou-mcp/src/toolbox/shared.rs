//! These tools as OneUptime AI reads with them on this server: for Ask AI and the chat as the
//! person who asks, for an investigation, a repair and a runbook's AI step as OneUptime itself
//! ([`ou_ai::shared_tool_reads`]). A question is answered alike wherever it is asked, with the
//! words, the label and the dashboard's page an MCP client gets.
//!
//! An MCP client's credential goes with every request for telemetry. Nobody has one here: the
//! same routes are asked in this process for whoever reads ([`AnalyticsReads`]).

use async_trait::async_trait;
use ou_ai::setup_actions::permission_refusal;
use ou_ai::shared_tool_reads::{SharedRead, SharedToolReader, NOT_READ_HERE};
use ou_ai::{ReadDetails, ToolExecutionOutcome};
use ou_analytics_api::in_process::AnalyticsReads;
use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{InteractionProps, ReadAudience};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::ai_only::{self, StatusPageAddresses};
use super::citation::CitationTarget;
use super::serialize::NO_ROWS;
use super::{definition, redact_again, taken_arguments, NotRun, Tool, ToolOutput, Toolbox, TOOLS};
use crate::api_client::{McpApiClient, McpApiResponse};
use crate::caller::ToolCaller;

/// This crate's tools as the reads OneUptime AI shares with it.
#[derive(Debug, Clone, Default)]
pub struct SharedToolReads {
    products: Option<ServerProducts>,
    telemetry: Option<AnalyticsReads>,
    status_pages: Option<StatusPageAddresses>,
}

impl SharedToolReads {
    /// The reads on a server that switches off some of `products`: a tool of one that is off
    /// reads nothing. The default keeps every product on.
    pub fn of(products: ServerProducts) -> Self {
        Self {
            products: Some(products),
            ..Self::default()
        }
    }

    /// Reads the telemetry through `routes`, a server's own, and no longer in the stores each
    /// read names.
    #[must_use]
    pub fn with_telemetry(mut self, routes: AnalyticsReads) -> Self {
        self.telemetry = Some(routes);
        self
    }

    /// Tells the address of a status page, by where `addresses` says that pages are served; an
    /// answer leaves it out otherwise.
    #[must_use]
    pub fn with_status_pages(mut self, addresses: StatusPageAddresses) -> Self {
        self.status_pages = Some(addresses);
        self
    }

    /// The telemetry's routes, asked for whoever `read` is for; none without a store of it.
    fn telemetry_for(&self, read: &SharedRead<'_>, caller: &ToolCaller) -> Option<TelemetryFor> {
        let routes = match (&self.telemetry, read.clickhouse) {
            (Some(routes), _) => routes.clone(),
            (None, Some(client)) => AnalyticsReads::over_stores(client.clone(), read.pool),
            (None, None) => return None,
        };
        // The routes leave out what a company's people wrote to its AI tools for anybody who may
        // not read it, but OneUptime itself they give everything unless it reads for an audience.
        let reads_everything = caller.props.reads_everything();
        let asker = match reads_everything && !read.reads_company_ai_chats {
            true => ReadAudience::of_project(read.project_id).read_props(),
            false => caller.props.clone(),
        };
        Some(TelemetryFor { routes, asker })
    }
}

/// The telemetry's routes, asked in this process for one asker.
#[derive(Debug)]
struct TelemetryFor {
    routes: AnalyticsReads,
    asker: InteractionProps,
}

#[async_trait]
impl McpApiClient for TelemetryFor {
    async fn post_json(
        &self,
        path: &str,
        body: Value,
        _headers: &[(String, String)],
    ) -> Result<McpApiResponse, String> {
        // The app serves them under /api.
        let path = path.strip_prefix("/api").unwrap_or(path);
        let (status, body) = self.routes.post(&self.asker, path, &body).await?;
        Ok(McpApiResponse { status, body })
    }
}

/// Who a tool reads as: `props`, in `project_id` and in no other project, whatever they say. It
/// is what holds a run without a person to its project: OneUptime itself, like a server admin,
/// may read every project, and the tools leave the project to their caller.
fn caller_in(project_id: Uuid, props: &InteractionProps) -> ToolCaller {
    let project_id = project_id.to_string();
    ToolCaller {
        props: InteractionProps {
            tenant_id: Some(project_id.clone()),
            is_multi_tenant_request: false,
            // A tool that only reads can never write, whatever its caller may.
            is_read_only_credential: true,
            ..props.clone()
        },
        project_id,
        headers: Vec::new(),
    }
}

/// The tool `name`, what it is called and what of `given` it takes: one an MCP client has too, or
/// one of OneUptime AI's own.
fn asked(
    name: &str,
    given: &Map<String, Value>,
) -> Option<(&'static Tool, &'static str, Map<String, Value>)> {
    if let Some(own) = ai_only::named(name) {
        return Some((&own.tool, own.tool.name, own.taken(given)));
    }
    let tool = TOOLS.iter().find(|tool| tool.name == name)?;
    let definition = definition(name)?;
    let taken = taken_arguments(definition, given);
    Some((tool, definition.title.as_str(), taken))
}

/// What `tool` found, as the model reads it. An answer starts with what was read, such as the
/// window and how many there are in all: a model is told it nowhere else, and an MCP client in the
/// citation. What is not there is told in words of its own, which name it already.
fn found(tool: &Tool, title: &str, output: ToolOutput) -> ToolExecutionOutcome {
    let ToolOutput {
        result,
        label,
        target,
    } = output;
    let named = match label.is_empty() {
        true => title,
        false => label.as_str(),
    };
    let (label, _) = redact_again(named, tool.redaction);
    let (data, redactions) = redact_again(&result.text, tool.redaction);
    let is_a_list = result.row_count > 0 || result.text.starts_with(NO_ROWS);
    ToolExecutionOutcome {
        success: true,
        text: match target.is_some() || is_a_list {
            true => format!("{label}\n{data}"),
            false => data,
        },
        row_count: Some(result.row_count),
        error_message: None,
        details: Some(ReadDetails {
            label,
            target: target.as_ref().map(CitationTarget::to_json),
            redaction_count: result.redaction_count + redactions,
            is_truncated: result.is_truncated,
        }),
    }
}

/// A tool that was refused: what the model is told, and why.
fn refused(text: String, why: String) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        success: false,
        text,
        row_count: None,
        error_message: Some(why),
        details: None,
    }
}

#[async_trait]
impl SharedToolReader for SharedToolReads {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        let name = read.tool_name;
        let Some((tool, title, taken)) = asked(name, read.arguments) else {
            return Err(NOT_READ_HERE.to_owned());
        };
        let caller = caller_in(read.project_id, read.props);
        let telemetry = self.telemetry_for(&read, &caller);
        let toolbox = Toolbox {
            service: read.service,
            auth: None,
            api: telemetry
                .as_ref()
                .map(|telemetry| telemetry as &dyn McpApiClient),
            analytics: None,
            pool: Some(read.pool),
            products: self.products.as_ref(),
            dashboard_base_url: None,
            status_pages: self.status_pages.as_ref(),
            code_commits: read.code_commits,
            code_readers: None,
        };
        // Refused in the words of Node's `AIToolbox.executeTool`.
        match toolbox.run_as(tool, &caller, &taken).await {
            Ok(output) => Ok(found(tool, title, output)),
            Err(NotRun::Gate(groups)) => {
                let held =
                    RbacEngine::held_permissions_for(&caller.props, Some(&caller.project_id));
                let (text, _) = permission_refusal(name, &held, &groups);
                Ok(refused(text, format!("Permission denied for tool: {name}")))
            }
            Err(NotRun::ProductOff(message)) => Ok(refused(
                format!("Not done: {message} Do not retry it, and do not offer to set it up another way. Tell the user plainly that it was not done, and who can switch it on."),
                message,
            )),
            Err(NotRun::Failed(error)) if error.refusal.is_some() => Ok(refused(
                format!(
                    "Refused: {name} was not allowed for the current user. {} Do not retry it. Tell the user plainly that it was not done, and why.",
                    error.message
                ),
                error.message,
            )),
            Err(NotRun::Failed(error)) => Err(error.message),
        }
    }
}
