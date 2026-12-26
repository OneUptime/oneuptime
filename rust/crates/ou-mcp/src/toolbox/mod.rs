//! OneUptime AI's read-only tools as MCP tools (Node's `SreIntelligenceTools` on
//! `Common/Server/Utils/AI/Toolbox`): a trace's spans, the logs of an incident, how long
//! operations take - what an agent investigates with (#14465).
//!
//! As in Node, a tool runs as its caller - a project's API key, or a client signed in to a
//! project - in that project alone, and it can never write: the caller's credential is read-only
//! to it, whatever it may do elsewhere. Before a tool reads anything:
//! - arguments its input schema does not name are dropped;
//! - the caller must hold one of the permissions it needs, with no team of theirs blocking any of
//!   them, on some labels or on all ([`Gate`]);
//! - every product it is of must be on, on this server.
//!
//! What it reads is then held to what the caller may open in the dashboard: see
//! [`read::Reader`]. Its answer is redacted, held to a size, and says what it was read from, with
//! a link to the dashboard's page that shows it.
//!
//! `tools.json` holds the tools as Node's server listed them: their names, titles, descriptions,
//! input schemas and toolsets.

mod ai_only;
mod args;
mod attributes;
mod azure_metrics;
mod baseline;
mod change_details;
mod changes;
mod citation;
mod code;
mod containers;
mod context;
mod error;
mod exceptions;
mod feature_flags;
mod insights;
mod investigation;
mod logs;
mod metrics;
mod monitors;
mod on_call;
mod profile_kinds;
mod profiles;
mod read;
mod resources;
mod responses;
mod rum;
mod runbooks;
mod security;
mod serialize;
mod shared;
mod slos;
mod traces;

use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;
use std::sync::OnceLock;
use std::time::Duration;

use chrono::Utc;
use ou_ai::code_host_commits::CodeHostCommits;
use ou_ai::meaning;
use ou_ai::read_widgets::{shown, ReadLabel, ReadWidget};
use ou_ai::setup_actions::holds_any_of;
use ou_ai::shared_tool_reads::PlatformAnswers;
use ou_ai::{RedactionOptions, ToolResultSerializer};
use ou_analytics_api::AnalyticsApiState;
use ou_base_api::AuthResolver;
use ou_db_pg::rbac::RbacEngine;
use ou_db_pg::server_products::{product_off_message, ProductKey, ServerProducts};
use ou_db_pg::{InteractionProps, PgService};
use ou_schema_ir::find_ch_table;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

pub use self::ai_only::StatusPageAddresses;
use self::args::Args;
use self::citation::{citation, derived_target, CitationTarget};
use self::error::ToolError;
use self::read::Reader;
use self::serialize::{Serialized, HIDE_ALL, KEEP_OBSERVABLES};
pub use self::shared::SharedToolReads;
use crate::api_client::McpApiClient;
use crate::caller::{resolve_caller, ToolCaller, ToolFamily};
use crate::catalog::{
    not_run_message, McpOperation, McpToolAccess, McpToolDescriptor, McpToolFailure,
    ToolAnnotations, ToolExecutionContext,
};

/// How long a tool may run (`TOOL_EXECUTION_TIMEOUT_MS`).
const TOOL_EXECUTION_TIMEOUT: Duration = Duration::from_secs(45);

/// The tools, in the words of a refusal.
const FAMILY: ToolFamily = ToolFamily {
    tools: "SRE intelligence tools",
    subject: "SRE intelligence MCP tools",
    makes_changes: false,
};

/// The permissions that read every kind of telemetry.
macro_rules! telemetry_readers {
    ($($own:literal),* $(,)?) => {
        &[
            "ProjectOwner",
            "ProjectAdmin",
            "ProjectMember",
            "Viewer",
            "TelemetryAdmin",
            "TelemetryMember",
            "TelemetryViewer",
            $($own),*
        ]
    };
}

/// The permissions that read each kind of telemetry.
const TRACE_READERS: &[&str] = telemetry_readers!("ReadTelemetryServiceTraces");
const LOG_READERS: &[&str] = telemetry_readers!("ReadTelemetryServiceLog");
const METRIC_READERS: &[&str] = telemetry_readers!("ReadTelemetryServiceMetrics");
const PROFILE_READERS: &[&str] = telemetry_readers!("ReadTelemetryServiceProfiles");

/// The permissions that read each kind of telemetry of one resource: the same, and the one that
/// reads every operational resource.
const RESOURCE_TRACE_READERS: &[&str] =
    telemetry_readers!("ReadTelemetryServiceTraces", "ReadAllOperationalResources");
const RESOURCE_LOG_READERS: &[&str] =
    telemetry_readers!("ReadTelemetryServiceLog", "ReadAllOperationalResources");
const RESOURCE_METRIC_READERS: &[&str] =
    telemetry_readers!("ReadTelemetryServiceMetrics", "ReadAllOperationalResources");

/// The permissions that read security events.
const SECURITY_READERS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "SecurityAdmin",
    "SecurityMember",
    "SecurityViewer",
    "ReadSecurityEvent",
];

/// What a tool did.
#[derive(Debug)]
struct ToolOutput {
    /// What it found, as the agent reads it.
    result: Serialized,
    /// What it was read from, in words.
    label: ReadLabel,
    /// The dashboard's page that shows it.
    target: Option<CitationTarget>,
    /// What OneUptime AI's answer shows of it.
    widget: Option<ReadWidget>,
}

impl ToolOutput {
    fn of(
        result: Serialized,
        label: impl Into<ReadLabel>,
        target: impl Into<Option<CitationTarget>>,
    ) -> Self {
        Self {
            result,
            label: label.into(),
            target: target.into(),
            widget: None,
        }
    }

    /// With `widget` shown under the answer, its Open leading to the page that shows it all.
    fn showing(self, widget: Option<ReadWidget>) -> Self {
        let page = self.target.as_ref().map(CitationTarget::to_json);
        let widget = match (widget, page) {
            (Some(widget), Some(page)) => Some(widget.opening(page)),
            (widget, _) => widget,
        };
        Self { widget, ..self }
    }
}

type Running<'a> = Pin<Box<dyn Future<Output = Result<ToolOutput, ToolError>> + Send + 'a>>;

/// Who may run a tool (`ObservabilityTool.requiredPermissions`).
#[derive(Debug, Clone, Copy)]
enum Gate {
    /// Whoever holds one of these.
    AnyOf(&'static [&'static str]),
    /// Whoever may read records of this table, as the table itself says.
    ReadsTable(&'static str),
    /// Whoever may read records of one of these tables: a tool that reads two kinds of thing,
    /// and holds what it reads of each to the caller's own reads.
    ReadsAnyTable(&'static [&'static str]),
    /// Whoever both open (`getRequiredPermissionGroups`): a tool that reads two kinds of thing.
    Both(&'static [Gate; 2]),
    /// Whoever all of these open, which the tool's arguments name: what it reads is one of
    /// several kinds of thing, each with readers of its own.
    Asked(fn(&Args<'_>) -> Result<Vec<Gate>, ToolError>),
}

impl Gate {
    /// The permissions it asks for, a group for each kind of thing the tool reads
    /// (`getRequiredPermissionGroups`): its caller holds one of each group. Arguments that name
    /// nothing the tool reads are refused in words of their own; where they are not, they leave a
    /// group that nobody holds one of.
    fn groups(self, args: &Args<'_>) -> Result<Vec<Vec<&'static str>>, ToolError> {
        let readers = |table: &str| match ou_db_pg::find_table(table) {
            Some(table) => table.read_permissions(),
            // One of the telemetry's store.
            None => find_ch_table(table).map_or(&[][..], |table| table.read_permissions()),
        };
        let each = |gates: &[Self]| {
            let mut groups = Vec::new();
            for gate in gates {
                groups.extend(gate.groups(args)?);
            }
            if groups.is_empty() {
                groups.push(Vec::new());
            }
            Ok(groups)
        };
        match self {
            Self::AnyOf(permissions) => Ok(vec![permissions.to_vec()]),
            Self::ReadsTable(table) => Ok(vec![readers(table).to_vec()]),
            Self::ReadsAnyTable(tables) => Ok(vec![tables
                .iter()
                .flat_map(|table| readers(table).iter().copied())
                .collect()]),
            Self::Both(gates) => each(gates),
            Self::Asked(gates) => each(&gates(args)?),
        }
    }
}

/// Whether `props` hold one permission of each of `groups` (`HeldPermissionsUtil.holdsAnyOf` with
/// `labelledBlocksRefuse`), and no team of theirs blocks any of them, even on some labels.
/// Coarser than a record's own check, so that a tool which sums a project up never counts what a
/// block keeps from its caller. OneUptime itself and a server admin hold every permission.
fn holds_one_of_each(props: &InteractionProps, groups: &[Vec<&'static str>]) -> bool {
    if props.is_root || props.is_master_admin {
        return true;
    }
    let held = RbacEngine::held_permissions_for(props, props.tenant_id.as_deref());
    groups.iter().all(|group| holds_any_of(&held, group))
}

/// Why a tool did not run.
#[derive(Debug)]
enum NotRun {
    /// Its caller does not hold one permission of each of these groups.
    Gate(Vec<Vec<&'static str>>),
    /// A product it is of is switched off on this server, as this says.
    ProductOff(String),
    /// What its arguments, a read of it or the plan stopped it with.
    Failed(ToolError),
}

impl From<ToolError> for NotRun {
    fn from(error: ToolError) -> Self {
        Self::Failed(error)
    }
}

/// A tool this server runs.
struct Tool {
    name: &'static str,
    gate: Gate,
    /// The products it is of (`ToolProducts`): refused while one of them is off on this server.
    products: &'static [ProductKey],
    /// What is hidden of what it reads.
    redaction: RedactionOptions,
    run: for<'a> fn(Reader<'a>, Args<'a>) -> Running<'a>,
}

/// Every tool this server runs.
static TOOLS: &[Tool] = &[
    Tool {
        name: "get_trace",
        gate: Gate::AnyOf(TRACE_READERS),
        products: &[ProductKey::Traces],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(traces::get_trace(read, args)),
    },
    Tool {
        name: "query_traces",
        gate: Gate::AnyOf(TRACE_READERS),
        products: &[ProductKey::Traces],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(traces::query_traces(read, args)),
    },
    Tool {
        name: "log_histogram",
        gate: Gate::AnyOf(LOG_READERS),
        products: &[ProductKey::Logs],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(logs::log_histogram(read, args)),
    },
    Tool {
        name: "search_logs",
        gate: Gate::AnyOf(LOG_READERS),
        products: &[ProductKey::Logs],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(logs::search_logs(read, args)),
    },
    Tool {
        name: "lookup_context",
        gate: Gate::AnyOf(telemetry_readers!()),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(context::lookup_context(read, args)),
    },
    Tool {
        name: "query_metrics",
        gate: Gate::AnyOf(METRIC_READERS),
        products: &[ProductKey::Metrics],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(metrics::query_metrics(read, args)),
    },
    Tool {
        name: "top_exceptions",
        gate: Gate::AnyOf(telemetry_readers!("ReadTelemetryException")),
        products: &[ProductKey::Exceptions],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(exceptions::top_exceptions(read, args)),
    },
    Tool {
        name: "query_incidents",
        gate: Gate::ReadsTable("Incident"),
        products: &[ProductKey::Incidents],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(responses::query_incidents(read, args)),
    },
    Tool {
        name: "search_incidents",
        gate: Gate::ReadsTable("Incident"),
        products: &[ProductKey::Incidents],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(responses::search(read, args, &responses::INCIDENT)),
    },
    Tool {
        name: "get_incident_timeline",
        gate: Gate::ReadsTable("Incident"),
        products: &[ProductKey::Incidents],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(responses::timeline(read, args, &responses::INCIDENT)),
    },
    Tool {
        name: "query_alerts",
        gate: Gate::ReadsTable("Alert"),
        products: &[ProductKey::Alerts],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(responses::query_alerts(read, args)),
    },
    Tool {
        name: "search_alerts",
        gate: Gate::ReadsTable("Alert"),
        products: &[ProductKey::Alerts],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(responses::search(read, args, &responses::ALERT)),
    },
    Tool {
        name: "get_alert_timeline",
        gate: Gate::ReadsTable("Alert"),
        products: &[ProductKey::Alerts],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(responses::timeline(read, args, &responses::ALERT)),
    },
    Tool {
        name: "baseline_anomaly",
        gate: Gate::AnyOf(METRIC_READERS),
        products: &[ProductKey::Metrics],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(baseline::baseline_anomaly(read, args)),
    },
    Tool {
        name: "get_profile_hotspots",
        gate: Gate::AnyOf(PROFILE_READERS),
        products: &[ProductKey::Profiles],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(profiles::get_profile_hotspots(read, args)),
    },
    Tool {
        name: "compare_profiles",
        gate: Gate::AnyOf(PROFILE_READERS),
        products: &[ProductKey::Profiles],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(profiles::compare_profiles(read, args)),
    },
    Tool {
        name: "get_profile_function",
        gate: Gate::AnyOf(PROFILE_READERS),
        products: &[ProductKey::Profiles],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(profiles::get_profile_function(read, args)),
    },
    Tool {
        name: "recent_changes",
        gate: Gate::ReadsTable("Monitor"),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(changes::recent_changes(read, args)),
    },
    Tool {
        name: "get_change_details",
        // The same gate as recent_changes, which hands out the changeIds this reads.
        gate: Gate::ReadsTable("Monitor"),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(change_details::get_change_details(read, args)),
    },
    Tool {
        name: "find_code_for_exception",
        // Either opens it (Node's one list of both): the exception is read as the caller, and
        // the repository it resolves to is told only when the caller may read it.
        gate: Gate::ReadsAnyTable(&["TelemetryException", "CodeRepository"]),
        products: &[ProductKey::Code],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(code::find_code_for_exception(read, args)),
    },
    Tool {
        name: "search_code",
        gate: Gate::ReadsTable("CodeRepository"),
        products: &[ProductKey::Code],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(code::search_code(read, args)),
    },
    Tool {
        name: "read_code_file",
        gate: Gate::ReadsTable("CodeRepository"),
        products: &[ProductKey::Code],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(code::read_code_file(read, args)),
    },
    Tool {
        name: "query_feature_flag_impact",
        gate: Gate::AnyOf(TRACE_READERS),
        products: &[ProductKey::Traces],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(feature_flags::query_feature_flag_impact(read, args)),
    },
    Tool {
        name: "query_monitors",
        gate: Gate::ReadsTable("Monitor"),
        products: &[ProductKey::Monitors],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(monitors::query_monitors(read, args)),
    },
    Tool {
        name: "query_slos",
        gate: Gate::ReadsTable("ServiceLevelObjective"),
        products: &[ProductKey::Slos],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(slos::query_slos(read, args)),
    },
    Tool {
        name: "query_on_call_policies",
        gate: Gate::ReadsTable("OnCallDutyPolicy"),
        products: &[ProductKey::OnCall],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(on_call::query_on_call_policies(read, args)),
    },
    Tool {
        name: "get_on_call_status",
        gate: Gate::ReadsTable("OnCallDutyPolicySchedule"),
        products: &[ProductKey::OnCall],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(on_call::get_on_call_status(read, args)),
    },
    Tool {
        name: "query_on_call_pages",
        gate: Gate::ReadsTable("OnCallDutyPolicyExecutionLog"),
        products: &[ProductKey::OnCall],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(on_call::query_on_call_pages(read, args)),
    },
    Tool {
        name: "query_runbooks",
        gate: Gate::ReadsTable("Runbook"),
        products: &[ProductKey::Runbooks],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(runbooks::query_runbooks(read, args)),
    },
    Tool {
        name: "query_rum_applications",
        gate: Gate::ReadsTable("RumApplication"),
        products: &[ProductKey::Rum],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(rum::query_rum_applications(read, args)),
    },
    Tool {
        name: "query_rum_web_vitals",
        gate: Gate::Both(&[
            Gate::ReadsTable("RumApplication"),
            Gate::AnyOf(METRIC_READERS),
        ]),
        products: &[ProductKey::Rum],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(rum::query_rum_web_vitals(read, args)),
    },
    Tool {
        name: "get_ai_investigation",
        gate: Gate::ReadsTable("AIRun"),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(investigation::get_ai_investigation(read, args)),
    },
    Tool {
        name: "query_ai_insights",
        gate: Gate::ReadsTable("AIInsight"),
        products: &[ProductKey::AIInsights],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(insights::query_ai_insights(read, args)),
    },
    Tool {
        name: "query_telemetry_resources",
        gate: Gate::Asked(resources::inventory_gates),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(resources::query_telemetry_resources(read, args)),
    },
    Tool {
        name: "query_resource_telemetry",
        gate: Gate::Asked(resources::telemetry_gates),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(resources::query_resource_telemetry(read, args)),
    },
    Tool {
        name: "query_containers",
        gate: Gate::Asked(containers::gates),
        products: &[],
        redaction: HIDE_ALL,
        run: |read, args| Box::pin(containers::query_containers(read, args)),
    },
    Tool {
        name: "search_security_events",
        gate: Gate::AnyOf(SECURITY_READERS),
        products: &[ProductKey::SecurityEvents],
        redaction: KEEP_OBSERVABLES,
        run: |read, args| Box::pin(security::search_security_events(read, args)),
    },
    Tool {
        name: "security_event_summary",
        gate: Gate::AnyOf(SECURITY_READERS),
        products: &[ProductKey::SecurityEvents],
        redaction: KEEP_OBSERVABLES,
        run: |read, args| Box::pin(security::security_event_summary(read, args)),
    },
];

/// A tool as `tools/list` lists it.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Definition {
    name: String,
    title: String,
    description: String,
    input_schema: Value,
    /// The domain toolsets that hold it.
    toolsets: Vec<String>,
}

/// The tools' definitions, in the order Node listed them. `tools.json` is part of this crate: the
/// tests read it, and one that could not be read would leave its tools out of the catalog.
fn definitions() -> &'static [Definition] {
    static DEFINITIONS: OnceLock<Vec<Definition>> = OnceLock::new();
    DEFINITIONS.get_or_init(|| serde_json::from_str(include_str!("tools.json")).unwrap_or_default())
}

fn definition(name: &str) -> Option<&'static Definition> {
    definitions().iter().find(|tool| tool.name == name)
}

/// Whether `toolset` holds the tool `name`; none when it is not one of these tools.
pub(crate) fn in_toolset(name: &str, toolset: &str) -> Option<bool> {
    definition(name).map(|tool| tool.toolsets.iter().any(|held_by| held_by == toolset))
}

/// The tools this server offers, as Node's `generateSreIntelligenceTools` lists them.
pub(crate) fn descriptors() -> Vec<McpToolDescriptor> {
    definitions()
        .iter()
        .filter(|definition| TOOLS.iter().any(|tool| tool.name == definition.name))
        .map(|tool| McpToolDescriptor {
            name: tool.name.clone(),
            description: tool.description.clone(),
            input_schema: tool.input_schema.clone(),
            // `readOnlyToolAnnotations({ idempotent: true })`.
            annotations: ToolAnnotations {
                title: tool.title.clone(),
                read_only_hint: true,
                destructive_hint: false,
                idempotent_hint: true,
                open_world_hint: false,
            },
            access: McpToolAccess::Read,
            operation: McpOperation::Custom,
            table_name: None,
            crud_api_path: None,
            required_permissions: Vec::new(),
            is_analytics: false,
        })
        .collect()
}

/// What the tools run on.
#[derive(Clone, Copy)]
pub(crate) struct Toolbox<'a> {
    /// Where a tool reads records, as its caller.
    pub(crate) service: &'a PgService,
    /// Who the caller is.
    pub(crate) auth: Option<&'a dyn AuthResolver>,
    /// The server's routes, which a tool reads telemetry through as its caller.
    pub(crate) api: Option<&'a dyn McpApiClient>,
    /// The telemetry's store, for what no route answers.
    pub(crate) analytics: Option<&'a AnalyticsApiState>,
    /// The database a resource's telemetry is looked up in.
    pub(crate) pool: Option<&'a PgPool>,
    /// Whom the store is read for, when the server has told them apart already; else the caller's
    /// credential says it.
    pub(crate) asker: Option<&'a InteractionProps>,
    /// The products this server switches off; all are on without it.
    pub(crate) products: Option<&'a ServerProducts>,
    /// The dashboard's address (`DashboardClientUrl`), which an answer links what it read to.
    pub(crate) dashboard_base_url: Option<&'a str>,
    /// Where the installation serves its status pages; an MCP client has no tool that says it.
    pub(crate) status_pages: Option<&'a StatusPageAddresses>,
    /// What the platform answers OneUptime AI with; an MCP client has no tool that asks it.
    pub(crate) platform: Option<&'a dyn PlatformAnswers>,
    /// What repositories' histories are opened with, which `get_change_details` reads a
    /// change's commits through; none on a server that reads no repository.
    pub(crate) code_commits: Option<&'a CodeHostCommits>,
    /// What repositories' files are read with.
    pub(crate) code_readers: Option<&'a ou_ai::code_task::RepositoryReaders>,
}

impl Toolbox<'_> {
    /// Runs the tool `name` (`executeTool`), or `None` when it is not one of these.
    pub(crate) async fn run(
        &self,
        name: &str,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Option<Result<Value, McpToolFailure>> {
        let tool = TOOLS.iter().find(|tool| tool.name == name)?;
        Some(self.execute(tool, ctx, arguments).await)
    }

    async fn execute(
        &self,
        tool: &Tool,
        ctx: &ToolExecutionContext,
        arguments: &Map<String, Value>,
    ) -> Result<Value, McpToolFailure> {
        let (Some(auth), Some(_), Some(definition)) = (self.auth, self.api, definition(tool.name))
        else {
            return Err(McpToolFailure::from(not_run_message(tool.name)));
        };
        let caller = resolve_caller(auth, ctx, FAMILY).await?;
        let taken = taken_arguments(definition, arguments);
        let output = self
            .run_as(tool, &caller, &taken)
            .await
            .map_err(|not_run| {
                McpToolFailure::from(match not_run {
                    NotRun::Gate(_) => {
                        ToolError::not_allowed(format!("Permission denied for tool: {}", tool.name))
                    }
                    NotRun::ProductOff(message) => ToolError::not_allowed(message),
                    NotRun::Failed(error) => error,
                })
            })?;
        let output = ToolOutput {
            target: output.target.or_else(|| derived_target(tool.name, &taken)),
            ..output
        };
        Ok(self.answer(tool, definition, output, &caller.project_id))
    }

    /// Runs `tool` as `caller` with the arguments its schema takes: its gate and its products
    /// first (`refuseByGates`, then `refuseProductsOffOnServer`), then the tool, held to its time.
    async fn run_as(
        &self,
        tool: &Tool,
        caller: &ToolCaller,
        taken: &Map<String, Value>,
    ) -> Result<ToolOutput, NotRun> {
        let args = Args::new(taken, Utc::now());
        let groups = tool.gate.groups(&args)?;
        if !holds_one_of_each(&caller.props, &groups) {
            return Err(NotRun::Gate(groups));
        }
        if let Some(products) = self.products {
            if let Some(off) = products.first_off(tool.products).await {
                return Err(NotRun::ProductOff(product_off_message(off)));
            }
        }
        let reader = Reader {
            service: self.service,
            api: self.api,
            analytics: self.analytics,
            pool: self.pool,
            status_pages: self.status_pages,
            platform: self.platform,
            asker: self.asker,
            code_commits: self.code_commits,
            code_readers: self.code_readers,
            caller,
        };
        let output = tokio::time::timeout(TOOL_EXECUTION_TIMEOUT, (tool.run)(reader, args))
            .await
            .unwrap_or_else(|_| Err(ToolError::bad_data("Tool execution timed out.")))
            .inspect_err(|error| {
                tracing::debug!(tool = tool.name, error = %error.message, "a tool of OneUptime AI's did not run");
            })?;
        Ok(output)
    }

    /// The answer an MCP client gets, its words redacted once more, as a whole.
    fn answer(
        &self,
        tool: &Tool,
        definition: &Definition,
        output: ToolOutput,
        project_id: &str,
    ) -> Value {
        let ToolOutput {
            result,
            label,
            target,
            widget: _,
        } = output;
        let (data, redactions) = redact_again(&result.text, tool.redaction);
        let label = match label.text() {
            "" => definition.title.as_str(),
            text => text,
        };
        json!({
            "success": true,
            "tool": tool.name,
            "rowCount": result.row_count,
            "isTruncated": result.is_truncated,
            "redactionCount": result.redaction_count + redactions,
            "data": data,
            "citation": citation(
                label,
                target.as_ref(),
                self.dashboard_base_url,
                project_id,
                tool.redaction,
            ),
        })
    }
}

/// `text` redacted as a whole (`redactSreToolOutput`): what each of its values hid is a
/// placeholder already, so it counts only when it changes something.
fn redact_again(text: &str, options: RedactionOptions) -> (String, usize) {
    let pass = ToolResultSerializer::redact_and_omit_embedded_data(text, options);
    let more = match pass.text == text {
        true => 0,
        false => pass.redaction_count.max(1),
    };
    (pass.text, more)
}

/// The arguments the tool's input schema names (`readArgumentsTheSchemaTakes`): anything else is
/// dropped before the tool reads it.
fn taken_arguments(definition: &Definition, arguments: &Map<String, Value>) -> Map<String, Value> {
    let named: BTreeSet<&String> = definition
        .input_schema
        .get("properties")
        .and_then(Value::as_object)
        .map(|properties| properties.keys().collect())
        .unwrap_or_default();
    arguments
        .iter()
        .filter(|(key, _)| named.contains(key))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{UserPermission, UserTenantAccessPermission};

    const PROJECT: &str = "a1111111-1111-4111-8111-111111111111";

    fn caller_with(permissions: Vec<UserPermission>) -> InteractionProps {
        let mut props = InteractionProps::for_user("user", Some(PROJECT.to_owned()));
        props.user_tenant_access_permission.insert(
            PROJECT.to_owned(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    #[test]
    fn every_tool_is_defined_and_every_definition_runs() {
        let run: BTreeSet<&str> = TOOLS.iter().map(|tool| tool.name).collect();
        let defined: BTreeSet<&str> = definitions()
            .iter()
            .map(|tool| tool.name.as_str())
            .collect();
        assert_eq!(run, defined);
        assert_eq!(run.len(), TOOLS.len());
        assert_eq!(descriptors().len(), TOOLS.len());
        for tool in descriptors() {
            assert!(!tool.is_mutating(), "{}", tool.name);
            assert_eq!(
                tool.input_schema["additionalProperties"],
                json!(false),
                "{}",
                tool.name
            );
        }
    }

    #[test]
    fn a_gate_asks_for_one_permission_and_refuses_a_block_on_any() {
        let gate = Gate::AnyOf(&["ProjectMember", "ReadTelemetryServiceLog"]);
        let block = |permission: &str, labels: Vec<String>| UserPermission {
            is_block_permission: true,
            label_ids: labels,
            ..UserPermission::allow(permission.to_owned())
        };
        let member = || UserPermission::allow("ProjectMember".to_owned());
        let admits = |gate: Gate, permissions: Vec<UserPermission>| {
            let none = Map::new();
            gate.groups(&Args::new(&none, Utc::now()))
                .is_ok_and(|groups| holds_one_of_each(&caller_with(permissions), &groups))
        };
        assert!(admits(gate, vec![member()]));
        assert!(!admits(
            gate,
            vec![UserPermission::allow("ReadProjectIncident".to_owned())]
        ));
        assert!(!admits(gate, Vec::new()));
        // A team's block on a permission the caller does not use, even on one label, refuses it.
        assert!(!admits(
            gate,
            vec![member(), block("ReadTelemetryServiceLog", Vec::new())]
        ));
        assert!(!admits(
            gate,
            vec![
                member(),
                block("ReadTelemetryServiceLog", vec![PROJECT.to_owned()]),
            ]
        ));
        // A gate the arguments name none of admits nobody.
        assert!(!admits(Gate::Asked(|_| Ok(Vec::new())), vec![member()]));
        // OneUptime itself and a server admin hold every permission.
        assert!(holds_one_of_each(
            &InteractionProps::root(),
            &[vec!["ProjectMember"]]
        ));
        assert!(holds_one_of_each(
            &InteractionProps::master_admin(None::<String>),
            &[vec!["ProjectMember"]]
        ));
    }

    #[test]
    fn a_resource_is_read_by_whoever_reads_its_kind_and_what_it_sent() {
        let gate = Gate::Asked(resources::telemetry_gates);
        let opens = |permissions: &[&str], arguments: Value| {
            let held = permissions
                .iter()
                .map(|permission| UserPermission::allow((*permission).to_owned()))
                .collect();
            let arguments = arguments.as_object().cloned().unwrap_or_default();
            gate.groups(&Args::new(&arguments, Utc::now()))
                .map(|groups| holds_one_of_each(&caller_with(held), &groups))
                .map_err(|error| error.message)
        };
        let host_logs = json!({ "resourceType": "Host", "signal": "logs" });
        for (permissions, opened) in [
            (&["ProjectMember"][..], true),
            (&["ReadHost", "ReadTelemetryServiceLog"][..], true),
            (&["ReadHost", "ReadAllOperationalResources"][..], true),
            // Whoever reads all telemetry reads no host for it.
            (&["ReadAllOperationalResources"][..], false),
            (&["ReadHost"][..], false),
            (&["ReadTelemetryServiceLog"][..], false),
            (&["ReadHost", "ReadTelemetryServiceMetrics"][..], false),
            (&["ReadDockerHost", "ReadTelemetryServiceLog"][..], false),
        ] {
            assert_eq!(
                opens(permissions, host_logs.clone()),
                Ok(opened),
                "{permissions:?}"
            );
        }
        assert_eq!(
            opens(&["ProjectMember"], json!({ "resourceType": "Host" })),
            Err("signal must be metrics, logs or traces.".to_owned())
        );
    }

    #[test]
    fn arguments_the_schema_does_not_name_are_dropped() -> Result<(), String> {
        let definition = definition("get_trace").ok_or("get_trace")?;
        let given = json!({"traceId": "abc", "projectId": PROJECT, "isRoot": true});
        assert_eq!(
            Value::Object(taken_arguments(
                definition,
                given.as_object().ok_or("object")?
            )),
            json!({"traceId": "abc"})
        );
        Ok(())
    }

    #[test]
    fn a_second_pass_counts_only_what_it_hides() {
        let options = RedactionOptions::default();
        assert_eq!(
            redact_again("- actor=[redacted-email]", options),
            ("- actor=[redacted-email]".to_owned(), 0)
        );
        assert_eq!(
            redact_again("- a=ana@example.com", options),
            ("- a=[redacted-email]".to_owned(), 1)
        );
    }
}
