//! These tools as OneUptime AI reads with them on this server: for Ask AI and the chat as the
//! person who asks, for an investigation, a repair and a runbook's AI step as OneUptime itself
//! ([`ou_ai::shared_tool_reads`]). A question is answered alike wherever it is asked, with the
//! words, the label and the dashboard's page an MCP client gets.
//!
//! An MCP client's credential goes with every request for telemetry. Nobody has one here: the
//! same routes are asked in this process for whoever reads ([`AnalyticsReads`]).

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::read_widgets::ReadWidget;
use ou_ai::setup_actions::permission_refusal;
use ou_ai::shared_tool_reads::{
    not_allowed, product_is_off, refused, PlatformAnswers, SharedRead, SharedToolReader,
    NOT_READ_HERE,
};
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
    others: Option<Arc<dyn SharedToolReader>>,
    platform: Option<Arc<dyn PlatformAnswers>>,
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

    /// Leaves the tools this crate does not have to `others`: what stands on another domain's own
    /// words is read there. They read in the same project, as the same person, and only read.
    #[must_use]
    pub fn with_reads_of(mut self, others: Arc<dyn SharedToolReader>) -> Self {
        self.others = Some(others);
        self
    }

    /// Answers what the platform alone knows through `platform`: whether a data table is fresh,
    /// what it is built from, and what the threat feeds list. A tool that asks for it reads
    /// nothing otherwise.
    #[must_use]
    pub fn with_platform(mut self, platform: Arc<dyn PlatformAnswers>) -> Self {
        self.platform = Some(platform);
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
        label: named,
        target,
        widget,
    } = output;
    let named_or_title = match named.text() {
        "" => title,
        text => text,
    };
    let (label, _) = redact_again(named_or_title, tool.redaction);
    // Words that say what the label may not show are left out with it.
    let words = named.words().filter(|_| label == named.text());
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
            words,
            target: target.as_ref().map(CitationTarget::to_json),
            redaction_count: result.redaction_count + redactions,
            is_truncated: result.is_truncated,
            widget: widget.as_ref().map(ReadWidget::to_json),
        }),
    }
}

#[async_trait]
impl SharedToolReader for SharedToolReads {
    async fn read(&self, read: SharedRead<'_>) -> Result<ToolExecutionOutcome, String> {
        let name = read.tool_name;
        let caller = caller_in(read.project_id, read.props);
        let Some((tool, title, taken)) = asked(name, read.arguments) else {
            let Some(others) = &self.others else {
                return Err(NOT_READ_HERE.to_owned());
            };
            let props = &caller.props;
            return others.read(SharedRead { props, ..read }).await;
        };
        let telemetry = self.telemetry_for(&read, &caller);
        let toolbox = Toolbox {
            service: read.service,
            auth: None,
            api: telemetry
                .as_ref()
                .map(|telemetry| telemetry as &dyn McpApiClient),
            analytics: telemetry.as_ref().map(|telemetry| telemetry.routes.state()),
            pool: Some(read.pool),
            asker: telemetry.as_ref().map(|telemetry| &telemetry.asker),
            products: self.products.as_ref(),
            dashboard_base_url: None,
            status_pages: self.status_pages.as_ref(),
            platform: self.platform.as_deref(),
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
            Err(NotRun::ProductOff(message)) => Ok(product_is_off(message)),
            Err(NotRun::Failed(error)) if error.refusal.is_some() => {
                Ok(not_allowed(name, error.message))
            }
            Err(NotRun::Failed(error)) => Err(error.message),
        }
    }
}
