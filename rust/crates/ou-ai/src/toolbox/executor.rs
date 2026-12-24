//! Live PostgreSQL + ClickHouse `PgClickHouseToolExecutor` and dispatcher.

use super::*;
use crate::agentic::{ObservabilityToolExecutor, ToolExecutionOutcome};
use crate::ask_ai::carried_records::CarriedRecords;
use crate::record_actions::record_action;
use crate::telemetry_read_scope::TelemetryScope;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Live PostgreSQL + ClickHouse Tool Executor
// ============================================================================

/// Caller permission & scoping context passed into [`PgClickHouseToolExecutor`].
#[derive(Debug, Clone)]
pub struct ToolCallerContext {
    /// Scoped project UUID.
    pub project_id: Uuid,
    /// Optional signed-in user UUID (absent for autonomous runs).
    pub user_id: Option<Uuid>,
    /// Optional active `AIRun` UUID for run-only tools (`run_kubectl`, `run_infrastructure_command`).
    pub ai_run_id: Option<Uuid>,
    /// Whether mutating tools may execute (`false` in autonomous investigations).
    pub allow_mutations: bool,
    /// The incident or alert a run reports on, when everyone who may read it reads the report:
    /// the other private incidents and alerts of the project are then left out.
    pub shared_report_of: Option<Uuid>,
}

/// What the tools that set things up create records with (Node's toolbox created them through
/// each model's service): the app's own service, so every hook of a create runs, as `props` -
/// the person the tool acts for, or the AI run.
#[derive(Clone)]
pub struct ToolRecordWriter {
    /// The app's service, its create hooks registered.
    pub service: Arc<ou_db_pg::PgService>,
    /// Who creates: the person, or the run pinned to the project.
    pub props: ou_db_pg::InteractionProps,
}

/// The service is the app's and the props a person's: only who creates is printed.
impl std::fmt::Debug for ToolRecordWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRecordWriter")
            .field("user_id", &self.props.user_id)
            .field("tenant_id", &self.props.tenant_id)
            .finish_non_exhaustive()
    }
}

/// What a tool that sets something up answers on a server that gave it nothing to create with.
pub const TOOL_CREATES_NOT_WIRED_MESSAGE: &str =
    "OneUptime AI cannot create records here: this tool was given no service to create them through.";

/// Real production [`ObservabilityToolExecutor`] executing all 113 OneUptime AI tools
/// against PostgreSQL, ClickHouse, and AI agent `RunnerJob` queues with a 45-second
/// per-tool timeout (`#14463` Finding 4).
#[derive(Debug, Clone)]
pub struct PgClickHouseToolExecutor {
    pub(super) pool: PgPool,
    pub(super) clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    pub(super) caller: ToolCallerContext,
    pub(super) timeout: Duration,
    /// The incidents and alerts a pull request it opens carries, which its record names.
    pub(super) carried_records: CarriedRecords,
    /// What the tools that set things up create records with.
    pub(super) writer: Option<ToolRecordWriter>,
    /// The resources whose telemetry the person the tools run for may read, by telemetry
    /// table; none for a run that reads the whole project's.
    pub(super) telemetry_scopes: Option<BTreeMap<String, TelemetryScope>>,
    /// What reads a cloud account live, when not the one the server installed.
    pub(super) cloud_live_reader: Option<Arc<dyn crate::cloud_live_read::CloudLiveReader>>,
    /// What reads the incidents domain (Setup Health), when not the one the server installed.
    pub(super) incidents_tool_reader:
        Option<Arc<dyn crate::incidents_tool_reads::IncidentsToolReader>>,
    /// What reads connected code repositories, when not the ones the server installed.
    pub(super) code_readers: Option<Arc<crate::code_task::RepositoryReaders>>,
    /// The code repositories the tools list, search and read: those the run's AI rules name.
    pub(super) code_repositories: CodeRepositoryAllowance,
    /// What reads commit history and pull/merge requests for `get_change_details` (`#16581`).
    pub(super) code_commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
    /// Code task starter & gate state for Data Security AI fixes (`fix_data_security_issue_with_ai`).
    pub(super) code_tasks: Option<Arc<crate::code_task::CodeTaskApiState>>,
    /// What searches/reads OneUptime documentation (`search_docs`, `read_docs`), when not the
    /// process-wide reader installed by `ou-app`.
    pub(super) docs_tool_reader: Option<Arc<dyn crate::docs_tool_reads::DocsToolReader>>,
    /// What writes code changes/pull requests (`open_code_pull_request`, `commit_code_to_branch`).
    pub(super) code_writer: Option<Arc<dyn CodeWriteBackend>>,
    /// What executes cloud remediation responses on Data Security stores (`respond_on_data_store`).
    pub(super) data_store_responder: Option<Arc<dyn DataStoreResponseBackend>>,
    /// What executes and enforces two-person approval on `DataSecurityAiProposal` decisions
    /// (`decide_data_security_proposal`).
    pub(super) data_security_proposal_backend: Option<Arc<dyn DataSecurityProposalBackend>>,
    /// When executing on behalf of a viewer, authorizes parent infrastructure resource lookups
    /// through `PgService` under the viewer's `InteractionProps`.
    pub(super) viewer_resource_access:
        Option<(Arc<ou_db_pg::PgService>, ou_db_pg::InteractionProps)>,
    /// What commands may reach, for a run nobody asked for; none for a person, whose commands
    /// reach what they may read.
    pub(super) command_reach: Option<Arc<crate::command_reach::CommandReach>>,
    /// The live reads this run made: commands of its own, counted against its quota.
    pub(super) live_reads: Arc<std::sync::atomic::AtomicI64>,
    /// Whether the spans of the company AI tools' services (their people's chats with Claude
    /// Enterprise or Microsoft 365 Copilot) are read too: only for someone who may read them,
    /// a project's owners and admins (`LlmConversationPrivacy`). Left out otherwise, and always
    /// for a run as OneUptime, whose findings others read (`restrictSystemScope`).
    pub(super) reads_company_ai_chats: bool,
    /// Whether deployment billing / plan limits are active (`BILLING_ENABLED`) for setup actions.
    pub(super) billing_enabled: bool,
    /// Which server products are switched on; `None` when not restricted.
    pub(super) products: Option<ou_db_pg::server_products::ServerProducts>,
    /// Public dashboard origin URL used by setup actions when building links.
    pub(super) public_origin: Option<String>,
    /// Deployment plan limits enforced by setup actions when `billing_enabled` is `true`.
    pub(super) plan_limits: crate::setup_actions::plan_limits::PlanLimits,
    /// Active Enterprise Edition features (gates SCIM Push Groups team locks in setup actions).
    pub(super) enterprise_features:
        Option<Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures>>,
}

/// Structured ClickHouse `SELECT` query executed by [`PgClickHouseToolExecutor::run_ch_select`].
///
/// Carrying the target table and structured `WHERE` predicates explicitly ensures tenant
/// (`projectId`), viewer telemetry scopes (`telemetry_scopes`), and company AI chat privacy
/// (`without_company_ai_chats`) are applied deterministically without substring-parsing SQL
/// literals (which broke whenever a user search string contained `" FROM "` or `projectId = '...'`).
#[derive(Debug, Clone)]
pub struct ChSelectQuery {
    /// Comma-separated projection list (after `SELECT `).
    pub select: String,
    /// ClickHouse table queried after `FROM `.
    pub table: &'static str,
    /// Optional table name used to look up `telemetry_scopes` when it differs from `table`
    /// (for example, `MetricBaselineHourly` is authorized under `MetricItemV3`, and
    /// `ProfileSampleItemV3` is authorized under `ProfileItemV3`).
    pub scope_table: Option<&'static str>,
    /// Additional `WHERE` predicates (AND-ed after `projectId`, telemetry scopes, and company AI
    /// chat exclusions). Any predicate containing `OR` is parenthesized automatically.
    pub conditions: Vec<String>,
    /// Optional trailing clause (`GROUP BY ... ORDER BY ... LIMIT ...`).
    pub suffix: String,
}

impl ChSelectQuery {
    /// Creates a structured `SELECT` query targeting `table`.
    pub fn new(
        select: impl Into<String>,
        table: &'static str,
        conditions: Vec<String>,
        suffix: impl Into<String>,
    ) -> Self {
        Self {
            select: select.into(),
            table,
            scope_table: None,
            conditions,
            suffix: suffix.into(),
        }
    }

    /// Sets an alternate table name for `telemetry_scopes` authorization.
    #[must_use]
    pub fn with_scope_table(mut self, scope_table: &'static str) -> Self {
        self.scope_table = Some(scope_table);
        self
    }
}

/// Why a read of spans is not run: which services' chats it must leave out could not be read,
/// and a read that cannot leave them out reads nothing (Node's lookup fails closed).
pub const COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE: &str =
    "These spans could not be read without the company AI tools' chats, so nothing was read.";

/// The only telemetry table the company AI tools' chats are kept in.
pub(super) const SPANS_TABLE: &str = "SpanItemV3";

/// Why a telemetry query held to someone's resources is not run: it reads a table whose scope
/// was not worked out, or is not of the shape the scope is written into.
pub const TELEMETRY_NOT_HELD_MESSAGE: &str =
    "This telemetry could not be read only from the resources you may read, so nothing was read.";

impl PgClickHouseToolExecutor {
    /// Creates a live executor backed by PostgreSQL and an optional ClickHouse query client.
    pub fn new(
        pool: PgPool,
        clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
        caller: ToolCallerContext,
    ) -> Self {
        Self {
            pool,
            clickhouse,
            caller,
            timeout: TOOL_EXECUTION_TIMEOUT,
            carried_records: CarriedRecords::default(),
            writer: None,
            telemetry_scopes: None,
            cloud_live_reader: None,
            incidents_tool_reader: None,
            code_readers: None,
            code_repositories: EVERY_CODE_REPOSITORY,
            code_commits: None,
            code_tasks: None,
            docs_tool_reader: None,
            code_writer: None,
            data_store_responder: None,
            data_security_proposal_backend: None,
            viewer_resource_access: None,
            command_reach: None,
            live_reads: Arc::default(),
            reads_company_ai_chats: false,
            billing_enabled: false,
            products: None,
            public_origin: None,
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            enterprise_features: None,
        }
    }

    /// Reads the company AI tools' chats too: for someone who may read them
    /// ([`crate::telemetry_read_scope::reads_company_ai_chats`]).
    #[must_use]
    pub fn reading_company_ai_chats(mut self) -> Self {
        self.reads_company_ai_chats = true;
        self
    }

    /// Reads telemetry only from the resources `scopes` lets the person the tools run for read,
    /// table by table (Node's `ToolArgs.scopeServiceIds`): a query of a table `scopes` does not
    /// name is not run.
    #[must_use]
    pub fn with_telemetry_scopes(mut self, scopes: BTreeMap<String, TelemetryScope>) -> Self {
        self.telemetry_scopes = Some(scopes);
        self
    }

    /// Renders a structured [`ChSelectQuery`] with mandatory `projectId`, `telemetry_scopes`,
    /// and company AI chat (`LlmConversationPrivacy`) filters applied directly on the query
    /// structure rather than substring-parsing rendered SQL.
    pub(super) async fn build_ch_select_sql(
        &self,
        query: &ChSelectQuery,
    ) -> Result<String, String> {
        if query.table.is_empty()
            || !query
                .table
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        {
            return Err(TELEMETRY_NOT_HELD_MESSAGE.to_string());
        }
        let mut all_conds = vec![format!("projectId = '{}'", self.caller.project_id)];
        if let Some(scopes) = &self.telemetry_scopes {
            let auth_table = query.scope_table.unwrap_or(query.table);
            let scope = scopes
                .get(auth_table)
                .ok_or_else(|| TELEMETRY_NOT_HELD_MESSAGE.to_string())?;
            if !scope.is_project_wide() {
                all_conds.extend(scope.conditions());
            }
        }
        if !self.reads_company_ai_chats && query.table == SPANS_TABLE {
            let restricted =
                crate::insight_scan::restricted_service_ids(&self.pool, self.caller.project_id)
                    .await
                    .map_err(|error| {
                        tracing::warn!(%error, "the company AI tools' services were not read");
                        COMPANY_AI_CHATS_NOT_LEFT_OUT_MESSAGE.to_string()
                    })?;
            if !restricted.is_empty() {
                let mut left_out: Vec<String> = restricted
                    .iter()
                    .map(|id| format!("'{}'", ch_escape(&id.to_lowercase())))
                    .collect();
                left_out.sort();
                all_conds.push(format!("primaryEntityId NOT IN ({})", left_out.join(", ")));
            }
        }
        for cond in &query.conditions {
            let trimmed = cond.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.to_ascii_uppercase().contains(" OR ") {
                all_conds.push(format!("({trimmed})"));
            } else {
                all_conds.push(trimmed.to_string());
            }
        }
        let suffix = query.suffix.trim();
        let space_suffix = if suffix.is_empty() {
            String::new()
        } else {
            format!(" {suffix}")
        };
        Ok(format!(
            "SELECT {} FROM {} WHERE {}{}",
            query.select.trim(),
            query.table,
            all_conds.join(" AND "),
            space_suffix,
        ))
    }

    /// Reads cloud accounts live through `reader` rather than the server's.
    #[must_use]
    pub fn with_cloud_live_reader(
        mut self,
        reader: Arc<dyn crate::cloud_live_read::CloudLiveReader>,
    ) -> Self {
        self.cloud_live_reader = Some(reader);
        self
    }

    /// Reads the incidents domain (Setup Health) through `reader` rather than the server's.
    #[must_use]
    pub fn with_incidents_tool_reader(
        mut self,
        reader: Arc<dyn crate::incidents_tool_reads::IncidentsToolReader>,
    ) -> Self {
        self.incidents_tool_reader = Some(reader);
        self
    }

    /// Reads connected code repositories through `readers` rather than the server's.
    #[must_use]
    pub fn with_code_readers(mut self, readers: Arc<crate::code_task::RepositoryReaders>) -> Self {
        self.code_readers = Some(readers);
        self
    }

    /// Lists, searches and reads only `repositories`, those the AI rules of the run name
    /// (`ToolContext.codeRepositoryAllowance`): the others are not named either.
    #[must_use]
    pub(crate) fn with_code_repositories(mut self, repositories: CodeRepositoryAllowance) -> Self {
        self.code_repositories = repositories;
        self
    }

    /// What reads the code repositories the tools may read: the readers given to this executor,
    /// else the server's.
    pub(super) fn repository_readers(&self) -> Option<Arc<crate::code_task::RepositoryReaders>> {
        let readers = self
            .code_readers
            .clone()
            .or_else(crate::code_reads::installed_repository_readers)?;
        Some(Arc::new(readers.held_to(self.code_repositories.clone())))
    }

    /// Reads shipped commits and pull/merge requests for `get_change_details` through `commits`
    /// rather than the process-wide installed reader (`#16581`).
    #[must_use]
    pub fn with_code_commits(
        mut self,
        commits: Arc<crate::code_host_commits::CodeHostCommits>,
    ) -> Self {
        self.code_commits = Some(commits);
        self
    }

    /// Returns the `PgService` and `InteractionProps` for PostgreSQL read tools: viewer-scoped
    /// when `viewer_resource_access` is set, otherwise a project-pinned root `PgService` over
    /// `self.pool` so autonomous and viewer-scoped calls run identical relational queries.
    pub(super) fn pg_reader(&self) -> (Arc<ou_db_pg::PgService>, ou_db_pg::InteractionProps) {
        if let Some((service, props)) = &self.viewer_resource_access {
            return (Arc::clone(service), props.clone());
        }
        let service = Arc::new(ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(self.pool.clone(), None)),
            ou_db_pg::PgServiceConfig::without_key(),
        ));
        let mut props = ou_db_pg::InteractionProps::root();
        props.tenant_id = Some(self.caller.project_id.to_string());
        (service, props)
    }

    /// Starts Data Security AI code-fix tasks through `code_tasks` (running `CodeTaskGate`,
    /// valid `CodeFixTaskType`, and full task context).
    #[must_use]
    pub fn with_code_tasks(mut self, code_tasks: Arc<crate::code_task::CodeTaskApiState>) -> Self {
        self.code_tasks = Some(code_tasks);
        self
    }

    /// Searches and reads OneUptime documentation through `reader` rather than the server's.
    #[must_use]
    pub fn with_docs_tool_reader(
        mut self,
        reader: Arc<dyn crate::docs_tool_reads::DocsToolReader>,
    ) -> Self {
        self.docs_tool_reader = Some(reader);
        self
    }

    /// Writes code commits and pull requests through `writer` rather than the server's.
    #[must_use]
    pub fn with_code_writer(mut self, writer: Arc<dyn CodeWriteBackend>) -> Self {
        self.code_writer = Some(writer);
        self
    }

    /// Executes cloud Data Security store responses through `responder` rather than the server's.
    #[must_use]
    pub fn with_data_store_responder(
        mut self,
        responder: Arc<dyn DataStoreResponseBackend>,
    ) -> Self {
        self.data_store_responder = Some(responder);
        self
    }

    /// Executes and enforces two-person approval on Data Security AI proposals through `backend`
    /// rather than the process-wide installed backend (`A4-T8-02`).
    #[must_use]
    pub fn with_data_security_proposal_backend(
        mut self,
        backend: Arc<dyn DataSecurityProposalBackend>,
    ) -> Self {
        self.data_security_proposal_backend = Some(backend);
        self
    }

    /// Authorizes parent infrastructure resource reads for `query_resource_telemetry` as `props`.
    #[must_use]
    pub fn with_viewer_resource_access(
        mut self,
        service: Arc<ou_db_pg::PgService>,
        props: ou_db_pg::InteractionProps,
    ) -> Self {
        self.viewer_resource_access = Some((service, props));
        self
    }

    /// Runs commands only on what `reach` holds.
    #[must_use]
    pub(crate) fn with_command_reach(
        mut self,
        reach: Arc<crate::command_reach::CommandReach>,
    ) -> Self {
        self.command_reach = Some(reach);
        self
    }

    /// Counts its live reads with those `live_reads` holds: one count for a run whose tools are
    /// run by more than one executor.
    #[must_use]
    pub(crate) fn counting_live_reads(
        mut self,
        live_reads: Arc<std::sync::atomic::AtomicI64>,
    ) -> Self {
        self.live_reads = live_reads;
        self
    }

    /// Creates the records the setup tools make through the app's `service`, as `props`, so
    /// every hook of a create runs (Node created them through each model's service).
    #[must_use]
    pub fn with_record_writer(
        mut self,
        service: Arc<ou_db_pg::PgService>,
        props: ou_db_pg::InteractionProps,
    ) -> Self {
        self.writer = Some(ToolRecordWriter { service, props });
        self
    }

    /// Configures whether billing and Free/plan caps are enforced for setup actions (#16410).
    #[must_use]
    pub fn with_billing_enabled(mut self, enabled: bool) -> Self {
        self.billing_enabled = enabled;
        self
    }

    /// Configures which server products are enabled for setup actions (#16410).
    #[must_use]
    pub fn with_server_products(
        mut self,
        products: Option<ou_db_pg::server_products::ServerProducts>,
    ) -> Self {
        self.products = products;
        self
    }

    /// Configures the public dashboard origin URL for setup actions (#16410).
    #[must_use]
    pub fn with_public_origin(mut self, public_origin: Option<String>) -> Self {
        self.public_origin = public_origin;
        self
    }

    /// Configures plan limits and pay-as-you-go checks for setup actions (#16410).
    #[must_use]
    pub fn with_plan_limits(
        mut self,
        plan_limits: crate::setup_actions::plan_limits::PlanLimits,
    ) -> Self {
        self.plan_limits = plan_limits;
        self
    }

    /// Configures active Enterprise Edition features for setup actions (such as gating SCIM
    /// Push Groups team locks).
    #[must_use]
    pub fn with_enterprise_features(
        mut self,
        enterprise_features: Option<Arc<dyn ou_db_pg::enterprise_features::EnterpriseFeatures>>,
    ) -> Self {
        self.enterprise_features = enterprise_features;
        self
    }

    /// A pull request it opens carries `records`: only people who may read each of them read
    /// what OneUptime keeps of it.
    #[must_use]
    pub(crate) fn with_carried_records(mut self, records: CarriedRecords) -> Self {
        self.carried_records = records;
        self
    }

    /// Overrides the per-tool execution timeout (default 45 seconds).
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    async fn dispatch(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Result<ToolExecutionOutcome, String> {
        let write_set: HashSet<&str> = ALL_AI_WRITE_TOOL_NAMES.iter().copied().collect();
        if write_set.contains(tool_name) && !self.caller.allow_mutations {
            return Err(format!(
                "Tool '{tool_name}' requires interactive user approval and cannot execute in read-only mode."
            ));
        }

        if let Some(outcome) = self.dispatch_pg_read_tool(tool_name, args).await {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_clickhouse_read_tool(tool_name, args).await {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_run_only_tool(tool_name, args).await {
            return outcome;
        }
        if let Some(outcome) = self.dispatch_write_tool(tool_name, args).await {
            return outcome;
        }
        Err(format!("Unknown AI tool '{tool_name}'."))
    }

    async fn dispatch_pg_read_tool(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Option<Result<ToolExecutionOutcome, String>> {
        Some(match tool_name {
            "lookup_context" => self.tool_lookup_context(args).await,
            "query_incidents" | "search_incidents" => self.tool_query_incidents(args).await,
            "get_incident_timeline" => self.tool_incident_timeline(args).await,
            "query_alerts" | "search_alerts" => self.tool_query_alerts(args).await,
            "get_alert_timeline" => self.tool_alert_timeline(args).await,
            "query_monitors" => self.tool_query_monitors(args).await,
            "query_slos" => self.tool_query_slos_full(args).await,
            "top_exceptions" => self.tool_top_exceptions_full(args).await,
            "query_telemetry_resources" => self.tool_query_telemetry_resources_full(args).await,
            "query_ai_insights" => self.tool_query_ai_insights_full(args).await,
            "get_ai_investigation" => self.tool_get_ai_investigation(args).await,
            "query_rum_applications" => self.tool_query_rum_applications(args).await,
            "query_cloud_accounts" => self.tool_query_cloud_accounts(args).await,
            "query_cloud_resource" => self.tool_query_cloud_resource(args).await,
            "query_scheduled_maintenance" => self.tool_query_scheduled_maintenance(args).await,
            "query_on_call_policies" => self.tool_query_on_call_policies(args).await,
            "get_on_call_status" => self.tool_get_on_call_status(args).await,
            "query_on_call_pages" => self.tool_query_on_call_pages(args).await,
            "query_status_pages" => self.tool_query_status_pages(args).await,
            "query_status_page_announcements" => {
                self.tool_query_status_page_announcements(args).await
            }
            "query_runbooks" => self.tool_query_runbooks(args).await,
            "query_workflows" => self.tool_query_workflows(args).await,
            "query_probes" => self.tool_query_probes(args).await,
            "query_teams" => self.tool_query_teams(args).await,
            "who_is_told" | "get_setup_health" => self.tool_incidents_read(tool_name, args).await,
            "query_security_cases" => self.tool_query_security_cases(args).await,
            "query_security_playbooks" => self.tool_query_security_playbooks(args).await,
            "query_data_stores" => self.tool_query_data_stores(args).await,
            "query_data_security_issues" => self.tool_query_data_security_issues(args).await,
            "query_data_store_access" => self.tool_query_data_store_access(args).await,
            "query_data_security_proposals" => self.tool_query_data_security_proposals(args).await,
            "get_data_table_freshness" | "get_data_table_lineage" => {
                self.tool_data_observability(tool_name, args).await
            }
            "list_code_repositories" => self.tool_list_code_repositories(args).await,
            "find_code_for_exception" | "search_code" | "read_code_file" => {
                self.tool_code_read(tool_name, args).await
            }
            "find_workflow_components" => self.tool_find_workflow_components(args).await,
            "check_workflow_draft" => Ok(Self::tool_check_workflow_draft(args)),
            "draft_data_security_rule" => self.tool_draft_data_security_rule(args).await,
            "search_docs" | "read_docs" | "find_dashboard_page" => {
                self.tool_help_navigation(tool_name, args).await
            }
            _ => return None,
        })
    }

    async fn dispatch_clickhouse_read_tool(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Option<Result<ToolExecutionOutcome, String>> {
        Some(match tool_name {
            "search_logs" => self.tool_ch_search_logs_full(args).await,
            "log_histogram" => self.tool_ch_log_histogram_full(args).await,
            "query_metrics" => self.tool_ch_query_metrics_full(args).await,
            "baseline_anomaly" => self.tool_ch_baseline_anomaly(args).await,
            "query_traces" => self.tool_ch_query_traces_full(args).await,
            "get_trace" => self.tool_ch_get_trace(args).await,
            "recent_changes" => self.tool_recent_changes_full(args).await,
            "get_change_details" => self.tool_ch_get_change_details_full(args).await,
            "query_resource_telemetry" => self.tool_ch_resource_telemetry(args).await,
            "query_rum_web_vitals" => self.tool_ch_rum_web_vitals(args).await,
            "query_containers" => self.tool_ch_containers(args).await,
            "query_network_transceivers" => self.tool_query_network_transceivers(args).await,
            "query_feature_flag_impact" => self.tool_ch_feature_flag_impact(args).await,
            "get_profile_hotspots" | "compare_profiles" | "get_profile_function" => {
                self.tool_ch_profiles(tool_name, args).await
            }
            "search_security_events" | "security_event_summary" | "security_entity_activity" => {
                self.tool_ch_security_events(tool_name, args).await
            }
            "lookup_threat_intel" => self.tool_ch_threat_intel(args).await,
            _ => return None,
        })
    }

    async fn dispatch_run_only_tool(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Option<Result<ToolExecutionOutcome, String>> {
        Some(match tool_name {
            "list_command_targets" => self.tool_list_command_targets().await,
            "run_kubectl" => self.tool_run_kubectl(args).await,
            "run_infrastructure_command" => self.tool_run_infrastructure_command(args).await,
            "roll_back_change" => self.tool_roll_back_change(args).await,
            // A run that may use the project's MCP servers has a toolkit for them
            // (`external_mcp::toolkit`), which answers these before they come here.
            "list_mcp_tools" | "call_mcp_tool" | "call_mcp_tool_with_approval" => {
                Err("No MCP server of this project can be used here.".to_string())
            }
            _ => return None,
        })
    }

    async fn dispatch_write_tool(
        &self,
        tool_name: &str,
        args: &Value,
    ) -> Option<Result<ToolExecutionOutcome, String>> {
        if let Some(action) = record_action(tool_name) {
            return Some(self.run_setup_action(action, args).await);
        }
        Some(match tool_name {
            "scrub_data_security_finding" => self.tool_scrub_data_security_finding(args).await,
            "judge_data_security_finding" => self.tool_judge_data_security_finding(args).await,
            "change_data_security_issue" => self.tool_change_data_security_issue(args).await,
            "set_data_store_owners" => self.tool_set_data_store_owners(args).await,
            "save_data_security_rule" => self.tool_save_data_security_rule(args).await,
            "respond_on_data_store" => self.tool_respond_on_data_store(args).await,
            "fix_data_security_issue_with_ai" => {
                self.tool_fix_data_security_issue_with_ai(args).await
            }
            "decide_data_security_proposal" => self.tool_decide_data_security_proposal(args).await,
            "open_code_pull_request" => self.tool_open_code_pull_request(args).await,
            "commit_code_to_branch" => self.tool_commit_code_to_branch(args).await,
            "update_workflow" => self.tool_update_workflow(args).await,
            "invite_people" => {
                self.run_setup_action(&crate::setup_actions::invite::InvitePeople, args)
                    .await
            }
            "set_up_paging" => {
                self.run_setup_action(&crate::setup_actions::paging::SetUpPaging, args)
                    .await
            }
            "add_to_on_call_policy" => {
                self.run_setup_action(&crate::setup_actions::paging::AddToOnCallPolicy, args)
                    .await
            }
            "apply_setup_health_fix" => {
                self.run_setup_action(&crate::setup_actions::health_fix::ApplySetupHealthFix, args)
                    .await
            }
            "set_how_to_reach_me" => {
                self.run_setup_action(&crate::setup_actions::ladder::SetHowToReachMe, args)
                    .await
            }
            "create_workflow" => {
                self.run_setup_action(&crate::setup_actions::workflow::CreateWorkflow, args)
                    .await
            }
            "set_up_website_monitoring" => {
                self.run_setup_action(&crate::setup_actions::website::SetUpWebsiteMonitoring, args)
                    .await
            }
            "set_up_monitor" => {
                self.run_setup_action(&crate::setup_actions::monitor::SetUpMonitor, args)
                    .await
            }
            "set_up_service_monitor" => {
                self.run_setup_action(
                    &crate::setup_actions::service_monitor::SetUpServiceMonitor,
                    args,
                )
                .await
            }
            "publish_status_page" => {
                self.run_setup_action(&crate::setup_actions::status_page::PublishStatusPage, args)
                    .await
            }
            "add_monitors_to_status_page" => {
                self.run_setup_action(
                    &crate::setup_actions::status_page::AddMonitorsToStatusPage,
                    args,
                )
                .await
            }
            "set_up_slo" => {
                self.run_setup_action(&crate::setup_actions::slo::SetUpSlo, args)
                    .await
            }
            _ => return None,
        })
    }
}

/// The production [`ObservabilityToolExecutor`] of `AiState`, shared by every project: each call
/// runs read-only on PostgreSQL and ClickHouse for the project it names, as a
/// [`PgClickHouseToolExecutor`] with no user, no AI run and no writes (#14408).
#[derive(Clone)]
pub struct ProjectScopedToolExecutor {
    pub(super) pool: PgPool,
    pub(super) clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    /// Whether the company AI tools' chats are read too
    /// ([`PgClickHouseToolExecutor::reading_company_ai_chats`]).
    pub(super) reads_company_ai_chats: bool,
    /// Resolves per-viewer telemetry scopes (label-scoped / owner-scoped permissions) when
    /// running through [`ObservabilityToolExecutor::for_viewer`] (#16409).
    pub(super) telemetry_read_scopes:
        Option<Arc<dyn crate::telemetry_read_scope::TelemetryReadScopes>>,
    /// Reads shipped commits and PRs for `get_change_details` (`#16581`).
    pub(super) code_commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
}

impl std::fmt::Debug for ProjectScopedToolExecutor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProjectScopedToolExecutor")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("reads_company_ai_chats", &self.reads_company_ai_chats)
            .field(
                "has_telemetry_read_scopes",
                &self.telemetry_read_scopes.is_some(),
            )
            .field("has_code_commits", &self.code_commits.is_some())
            .finish_non_exhaustive()
    }
}

impl ProjectScopedToolExecutor {
    /// Reads on `pool` and, for telemetry, `clickhouse`, leaving out the company AI tools'
    /// chats.
    pub fn new(pool: PgPool, clickhouse: Option<Arc<dyn ClickHouseQueryClient>>) -> Self {
        Self {
            pool,
            clickhouse,
            reads_company_ai_chats: false,
            telemetry_read_scopes: None,
            code_commits: None,
        }
    }

    /// Reads the company AI tools' chats too: for someone who may read them
    /// ([`crate::telemetry_read_scope::reads_company_ai_chats`]).
    #[must_use]
    pub fn reading_company_ai_chats(mut self) -> Self {
        self.reads_company_ai_chats = true;
        self
    }

    /// Attaches live per-viewer telemetry read scope resolution so label-scoped and
    /// owner-scoped viewers (e.g., ChatOps users in Slack/Teams) can query telemetry for
    /// their permitted resources while inaccessible resources remain filtered out (#16409).
    #[must_use]
    pub fn with_telemetry_read_scopes(
        mut self,
        scopes: Arc<dyn crate::telemetry_read_scope::TelemetryReadScopes>,
    ) -> Self {
        self.telemetry_read_scopes = Some(scopes);
        self
    }

    /// Attaches a commit-history reader for `get_change_details` (`#16581`).
    #[must_use]
    pub fn with_code_commits(
        mut self,
        commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
    ) -> Self {
        self.code_commits = commits;
        self
    }

    /// Whether telemetry (logs, metrics, traces, exceptions) can be read.
    pub fn has_clickhouse(&self) -> bool {
        self.clickhouse.is_some()
    }
}

#[async_trait]
impl ObservabilityToolExecutor for ProjectScopedToolExecutor {
    async fn execute_observability_tool(
        &self,
        project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| format!("Invalid projectId '{project_id}'."))?;
        let mut executor = PgClickHouseToolExecutor::new(
            self.pool.clone(),
            self.clickhouse.clone(),
            ToolCallerContext {
                project_id: project_uuid,
                user_id: None,
                ai_run_id: None,
                allow_mutations: false,
                shared_report_of: None,
            },
        );
        if self.reads_company_ai_chats {
            executor = executor.reading_company_ai_chats();
        }
        if let Some(commits) = &self.code_commits {
            executor = executor.with_code_commits(Arc::clone(commits));
        }
        executor
            .execute_observability_tool(project_id, tool_name, arguments)
            .await
    }

    fn for_company_ai_chat_readers(&self) -> Option<Arc<dyn ObservabilityToolExecutor>> {
        Some(Arc::new(self.clone().reading_company_ai_chats()))
    }

    fn is_live_toolbox(&self) -> bool {
        true
    }

    fn for_viewer(
        &self,
        service: Arc<ou_db_pg::PgService>,
        props: ou_db_pg::InteractionProps,
        project_id: Uuid,
    ) -> Option<Arc<dyn ObservabilityToolExecutor>> {
        Some(Arc::new(
            crate::evidence_for_viewer::ViewerScopedToolExecutor::new(
                self.pool.clone(),
                service,
                self.clickhouse.clone(),
                self.telemetry_read_scopes.clone(),
                props,
                project_id,
            )
            .with_code_commits(self.code_commits.clone()),
        ))
    }
}

#[async_trait]
impl ObservabilityToolExecutor for PgClickHouseToolExecutor {
    async fn execute_observability_tool(
        &self,
        _project_id: &str,
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Result<ToolExecutionOutcome, String> {
        let args_value = Value::Object(arguments.clone());
        // A command waits for its agent to take it and to run it, on deadlines of its own.
        if matches!(tool_name, "run_kubectl" | "run_infrastructure_command") {
            return self.dispatch(tool_name, &args_value).await;
        }
        match tokio::time::timeout(self.timeout, self.dispatch(tool_name, &args_value)).await {
            Ok(res) => res,
            Err(_) => Err(format!(
                "Tool '{tool_name}' timed out after {} seconds.",
                self.timeout.as_secs()
            )),
        }
    }
}

pub(super) fn json_outcome(val: Value, row_count: usize) -> ToolExecutionOutcome {
    ToolExecutionOutcome {
        success: true,
        text: val.to_string(),
        row_count: Some(row_count),
        error_message: None,
    }
}

pub(super) fn arg_str<'a>(args: &'a Value, key: &str) -> Option<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub(super) fn arg_uuid(args: &Value, key: &str) -> Option<Uuid> {
    arg_str(args, key).and_then(|s| Uuid::parse_str(s).ok())
}

pub(super) fn arg_limit(args: &Value, default_val: i64, max_val: i64) -> i64 {
    args.get("limit")
        .and_then(Value::as_i64)
        .unwrap_or(default_val)
        .clamp(1, max_val)
}

pub(super) fn ch_escape(raw: &str) -> String {
    ou_db_ch::escape_clickhouse_string(raw)
}

pub(super) fn parse_feature_flag_time_range(
    args: &Value,
) -> Result<(DateTime<Utc>, DateTime<Utc>), String> {
    let parse_ts = |key: &str, example: &str| -> Result<Option<DateTime<Utc>>, String> {
        let Some(raw) = arg_str(args, key) else {
            return Ok(None);
        };
        let dt = DateTime::parse_from_rfc3339(raw)
            .map(|dt| dt.with_timezone(&Utc))
            .map_err(|_| {
                format!("{key} \"{raw}\" is not a valid ISO 8601 timestamp (e.g. {example}).")
            })?;
        Ok(Some(dt))
    };
    let end = parse_ts("endTime", "2024-01-31T14:00:00Z")?.unwrap_or_else(Utc::now);
    let start =
        parse_ts("startTime", "2024-01-31T13:00:00Z")?.unwrap_or(end - ChronoDuration::hours(1));
    if start >= end {
        return Err("startTime must be before endTime.".to_string());
    }
    Ok((start.max(end - ChronoDuration::days(7)), end))
}

pub(super) fn ch_time_window(args: &Value, default_minutes: i64) -> (String, String) {
    let now = Utc::now();
    let mins = args
        .get("timeRangeMinutes")
        .and_then(Value::as_i64)
        .unwrap_or(default_minutes)
        .clamp(1, 30 * 24 * 60);
    let start = arg_str(args, "startTime")
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or_else(|| now - ChronoDuration::minutes(mins));
    let end = arg_str(args, "endTime")
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc))
        .unwrap_or(now);
    (start.to_rfc3339(), end.to_rfc3339())
}

#[cfg(test)]
mod dispatch_coverage_tests {
    use super::{
        record_action, ALL_AI_READ_TOOL_NAMES, ALL_AI_WRITE_TOOL_NAMES, RUN_ONLY_AI_TOOL_NAMES,
    };

    #[test]
    fn every_catalog_tool_is_explicitly_dispatched_without_synthetic_fallback() {
        let src = include_str!("executor.rs");
        let missing: Vec<&str> = ALL_AI_READ_TOOL_NAMES
            .iter()
            .chain(ALL_AI_WRITE_TOOL_NAMES.iter())
            .chain(RUN_ONLY_AI_TOOL_NAMES.iter())
            .copied()
            // An action on a record is found by its name, every other tool is named here.
            .filter(|name| record_action(name).is_none())
            .filter(|name| !src.contains(&format!("\"{name}\"")))
            .collect();
        assert!(
            missing.is_empty(),
            "Catalog tools missing explicit dispatch in toolbox/executor.rs: {missing:?}"
        );
        // Split literal so this test file itself doesn't self-match if scanned.
        let fake_status = concat!("approval_", "required");
        assert!(
            !src.contains(fake_status),
            "toolbox/executor.rs must never return synthetic {fake_status} placeholders"
        );
    }
}
