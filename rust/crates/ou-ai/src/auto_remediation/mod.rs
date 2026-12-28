//! What follows a fix OneUptime AI proposes or makes for an incident or an alert (Node's
//! `Utils/AutoRemediation` and `Utils/AI/Remediation`), worked every minute by the background
//! jobs.
//!
//! A fix is an `AutoRemediationSuggestion`: a runbook, a plan of commands, or changes through
//! the project's external MCP servers. An AI run works it out while it is `Planning`; then it is
//! proposed (`Suggested`), or it ran (`Approved`, `AutoExecuted`), or none applies
//! (`NoneApplicable`).
//!
//! One module per Node file, named after it:
//! - [`plan_runner`]: the run that picks a fix's runbook, proposes it or starts it, or says none
//!   applies (`RemediationPlanRunner.executePlan`), on [`fix_run`] (`AIInvestigationEngine`),
//!   reading for the fix's readers ([`read_audience`]: `RemediationReadAudience`), with how each
//!   runbook went before ([`track_record`]: `RemediationTrackRecordReader`) and the tool a round
//!   says why it ends without a fix with ([`round_run`]: `RemediationRoundRun`).
//! - [`stranded`]: a fix whose run ended without settling it is settled, saying why
//!   (`AutoRemediation:SettleStrandedSuggestions`,
//!   `RemediationPlanRunner.settleStrandedPlanningSuggestions`).
//! - [`approval`]: who may approve or dismiss one (`RemediationApproval`).
//! - [`cloud_dry_run`]: the cloud changes of one that waits for approval, checked by the
//!   account's Cloud AI agent without being made (`CloudChangeDryRun`).
//! - [`cloud_targets`]: what a change may name in a cloud account: a resource its inventory
//!   lists, and which code declares that (`CloudAiTargets`).
//! - [`verified_fix_runbook`]: one that worked, written down as a runbook
//!   (`VerifiedFixRunbook`).
//! - [`runbook_start`]: starts the runbook one is (`RunbookStarter`).
//! - [`verifier`]: each fix that ran is watched until its incident or alert is well again, or is
//!   not (`AutoRemediation:VerifyRemediations`, `RemediationVerifier`), read from [`subject`]'s
//!   state and monitors, or from its services and SLOs ([`telemetry_signals`],
//!   [`telemetry_recovery`] and [`telemetry_baseline`]: `TelemetryRemediationVerifier`).
//! - [`runbook_rollback`]: the runbook that undoes one that did not help (`CompensatingAction`).
//! - [`approved_plan`]: a fix's commands, run one after the other once a person approved them;
//!   [`command_rollback`]: each undone when they did not help; [`agent_job`], [`command_access`]
//!   and [`stored_plan`]: handed to the agent of their cluster or resource, where that still
//!   lets OneUptime AI change it, and recorded as they go (`CommandPlanExecutor`).
//! - [`mcp_fix_runner`]: a fix through the project's MCP servers, worked out by an AI run that
//!   records each change for approval or makes it (`McpRemediationRunner.executeRun`).
//! - [`mcp_changes`]: the changes through MCP servers a person approved, made one after the
//!   other (`McpRemediationRunner.executeApprovedCalls`); [`mcp_rollback`]: each undone by the
//!   undo tool its server names when they did not help (`executeCompensatingRollback`), as
//!   [`mcp_compensation`] binds it (`CompensatingAction`).
//! - [`git_ops_inspector`], [`git_ops_owner`] and [`revert_watch`]: who declares the object a
//!   kubectl command changes, and whether the change still stands (`GitOpsInspector`,
//!   `GitOpsOwnership`, `KubectlRevertWatch`).
//! - [`command_plan`], [`git_ops`], [`mcp_plan`]: the plans as the fix keeps them
//!   (`AiRemediationCommandPlan`, `AiRemediationGitOps`, `ExternalMcpToolCallPlan`).
//! - [`declared_code_change`]: a kubectl step a GitOps controller puts back, as the same change
//!   in the code that declares its workload, and what a Code task is asked to make it with
//!   (`DeclaredCodeChange`); the routes that ask for it are Code's
//!   ([`crate::code_task`], `DeclaredCodeChanges`); [`lasting_fix`]: the same change asked of
//!   Code by OneUptime on its own, or proposed on the fix's card, once its verification ended
//!   (`GitOpsLastingFixTrigger`).
//! - [`cloud_change_words`]: a cloud change in plain words (`CloudChangeWords`); a step that sets
//!   a value of a cloud resource its code declares is asked for in that code too
//!   ([`declared_code_change`]), and the pull request a task asked from a fix opens is linked on
//!   its record's feed ([`pull_request_notes`]: `DeclaredCodeChanges.onPullRequestOpened`).
//! - [`resource_type`]: the resources an AI agent gives OneUptime AI access to
//!   (`AiResourceType`).
//! - [`round_name`]: the name a round on a cluster or a resource carries
//!   (`RemediationRoundName`).
//! - [`suggestion`]: the fix's row, and the writes that settle it once
//!   (`AutoRemediationSuggestionService`).
//! - [`feed`]: what is said of it on the incident's or alert's feed, and in its channels;
//!   [`decision_entries`]: what is said once a person approved it, dismissed it or let it be tried
//!   again.

use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::PgService;
use sqlx::PgPool;

use crate::code_task::CodeTaskApiState;
use crate::external_mcp::toolkit::ExternalMcpAccess;
use crate::toolbox::ClickHouseQueryClient;

/// An enum stored by name, as Node's string enums are: `as_str` is the name, `from_value` the
/// member a stored name is, and it is written to JSON by its name.
macro_rules! stored_names {
    ($(#[$meta:meta])* pub enum $name:ident {
        $($(#[$member_meta:meta])* $member:ident = $stored:literal,)+
    }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$member_meta])* $member,)+
        }

        impl $name {
            /// The name it is stored by.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$member => $stored,)+
                }
            }

            /// The member stored as `value`, if it is one.
            pub fn from_value(value: &str) -> Option<Self> {
                match value {
                    $($stored => Some(Self::$member),)+
                    _ => None,
                }
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }
    };
}

pub mod agent_job;
pub mod approval;
pub mod approved_plan;
pub mod breakers;
pub mod chat_actions;
pub mod chat_message;
pub mod cloud_change_words;
pub mod cloud_dry_run;
mod cloud_round_context;
pub(crate) mod cloud_targets;
pub(crate) mod cluster_executor;
pub mod command_access;
pub mod command_plan;
pub mod command_policy;
pub mod command_rollback;
pub mod command_tools;
pub(crate) mod decision_entries;
pub mod declared_code_change;
mod earlier_fixes;
pub mod execution_runner;
pub mod feed;
pub(crate) mod fix_run;
pub mod git_ops;
pub mod git_ops_inspector;
pub mod git_ops_owner;
pub mod lasting_fix;
pub mod mcp_changes;
pub mod mcp_compensation;
pub mod mcp_fix_runner;
pub mod mcp_plan;
pub mod mcp_rollback;
pub mod openstack_workflow_fix;
mod plan_feed;
pub mod plan_runner;
mod previous_rounds;
pub mod pull_request_notes;
mod read_audience;
pub mod resource_type;
pub mod revert_watch;
mod rollout_undo;
pub mod round;
mod round_instructions;
pub mod round_name;
pub mod round_run;
mod round_text;
pub mod runbook_rollback;
pub mod runbook_start;
mod stored_plan;
pub mod stranded;
pub mod subject;
pub mod suggestion;
pub mod target_access;
pub mod telemetry_baseline;
pub mod telemetry_recovery;
pub mod telemetry_signals;
pub mod track_record;
pub mod verified_fix_runbook;
pub mod verifier;

/// What OneUptime goes by when the installation set no name of its own.
pub const DEFAULT_PRODUCT_NAME: &str = "OneUptime";

/// What the jobs over fixes read, write and post through.
#[derive(Clone)]
pub struct RemediationServices {
    /// The primary database: reads, and the writes Node makes straight to the table.
    pub pool: PgPool,
    /// The records' service, hooks and all.
    pub db: Arc<PgService>,
    /// What posts to an incident's or alert's Slack, Microsoft Teams and Mattermost channels.
    pub messaging: Arc<dyn WorkspaceMessaging>,
    /// The name the product goes by (`ProductBrandingText.getProductName`).
    pub product_name: String,
    /// Public base URL of the installation (e.g. `https://oneuptime.com`), used to build
    /// dashboard links in Slack/Teams remediation messages (`View in OneUptime`, track record links).
    pub dashboard_url: Option<String>,
    /// The telemetry store, which tells how the services of an incident with no monitor are.
    /// With none, such a fix is never said to have helped.
    pub clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    /// The products the server has on; none where they all are.
    pub server_products: Option<ServerProducts>,
    /// What the projects' MCP servers are reached with: a fix of changes through them is made,
    /// and undone, through it. Without it, none is made or undone.
    pub external_mcp: Option<ExternalMcpAccess>,
    /// Code, as OneUptime asks in it on its own: a kubectl fix a GitOps controller puts back gets
    /// its lasting pull request through it ([`lasting_fix`]). Without it, none is opened or
    /// proposed.
    pub code: Option<Arc<CodeTaskApiState>>,
}

impl std::fmt::Debug for RemediationServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemediationServices")
            .field("messaging", &self.messaging)
            .field("product_name", &self.product_name)
            .finish_non_exhaustive()
    }
}

impl RemediationServices {
    /// The services over `pool` and `db`, posting through `messaging`, as OneUptime.
    pub fn new(pool: PgPool, db: Arc<PgService>, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        Self {
            pool,
            db,
            messaging,
            product_name: DEFAULT_PRODUCT_NAME.to_string(),
            dashboard_url: None,
            clickhouse: None,
            server_products: None,
            external_mcp: None,
            code: None,
        }
    }

    /// The same, asking in Code with `code`.
    #[must_use]
    pub fn with_code(mut self, code: Option<Arc<CodeTaskApiState>>) -> Self {
        self.code = code;
        self
    }

    /// The same, reaching the projects' MCP servers with `external_mcp`.
    #[must_use]
    pub fn with_external_mcp(mut self, external_mcp: Option<ExternalMcpAccess>) -> Self {
        self.external_mcp = external_mcp;
        self
    }

    /// The same, reading telemetry from `clickhouse`.
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: Option<Arc<dyn ClickHouseQueryClient>>) -> Self {
        self.clickhouse = clickhouse;
        self
    }

    /// The same, on a server with the products `server_products` has on.
    #[must_use]
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }

    /// The same, of a product that goes by `product_name`, where the installation set one.
    #[must_use]
    pub fn with_product_name(mut self, product_name: Option<String>) -> Self {
        if let Some(name) = product_name.filter(|name| !name.trim().is_empty()) {
            self.product_name = name;
        }
        self
    }

    /// The same, building dashboard links against `dashboard_url`.
    #[must_use]
    pub fn with_dashboard_url(mut self, dashboard_url: Option<String>) -> Self {
        self.dashboard_url = dashboard_url
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
        self
    }

    /// "OneUptime AI", or the AI of the name the installation goes by (`getAiName`).
    pub fn ai_name(&self) -> String {
        format!("{} AI", self.product_name)
    }
}

/// `date.toISOString()`: UTC, to the millisecond.
pub fn iso_time(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}
