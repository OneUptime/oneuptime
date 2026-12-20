//! PostgreSQL-backed stores and backends for `ou-mcp`:
//!
//! - [`PgMcpBackend`]: implements [`McpToolBackend`] by delegating dynamic CRUD/list/count/get/
//!   create/update/delete calls to [`PgService`] with the caller's [`InteractionProps`] across all
//!   MCP-enabled PostgreSQL models in `ou-schema-ir` (with RBAC, tenant isolation, AlwaysAskWrites,
//!   and 10-attempt restricted-column strip retry).
//! - [`PgApiKeyVerifier`]: implements [`ApiKeyVerifier`] backed by [`ou_base_api::AuthResolver`]
//!   (e.g. `PgAuthResolver`) over PostgreSQL `ApiKey` and `Project` tables.
//! - [`PgLiveAccessChecker`]: implements [`LiveAccessChecker`] querying live uncached `"User"`,
//!   `"Project"`, `"McpOAuthGrant"` SSO freshness, and `AuthorizeMcpClient` block standing via
//!   PostgreSQL + [`AuthResolver`].
//! - [`PgProjectDirectory`]: implements [`ProjectDirectory`] over PostgreSQL `"Project"`.
//! - [`PgMcpOAuthStore`]: implements [`McpOAuthStore`] over Node's `"McpOAuthClient"`,
//!   `"McpOAuthGrant"`, and `"McpOAuthToken"` tables with atomic single-use authorization codes
//!   and grant-family revocation.
//! - [`PgMcpAuditStore`]: implements [`McpAuditStore`] persisting [`McpAuditEntry`] records to
//!   `ou_mcp_audit_log`.
//! - [`PgProjectEventAccessGuard`]: implements [`ProjectEventAccessGuard`] for `/mcp/events` and
//!   `/mcp/webhooks` over the live `"Project"` row (`ProjectService.isProjectBlocked`).

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_ai::code_host_commits::CodeHostCommits;
use ou_ai::code_task::CodeTaskApiState;
use ou_analytics_api::AnalyticsApiState;
use ou_base_api::{AuthResolver, ResolvedApiKey, SsoEvidence, MASTER_API_KEY_AUDIT_NAME};
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{
    find_table, CreateBy, DbError, InteractionProps, PgService, UserGlobalAccessPermission,
    UserTenantAccessPermission, UserType,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row as _};
use uuid::Uuid;

use crate::ai_outcomes::McpAiOutcomes;
use crate::always_ask::{
    asks_in_every_mode_refusal, compared_columns, do_critical_issues_page, find_always_ask_changes,
    AlwaysAskCondition, AlwaysAskWriteFound,
};
use crate::api_client::McpApiClient;
use crate::catalog::{
    execute_read_with_column_retry_reporting_status, extract_create_data, extract_owners_on_create,
    extract_update_data, extract_written, not_run_message, BackendReadError, McpCatalog,
    McpOperation, McpToolAccess, McpToolBackend, McpToolDescriptor, McpToolFailure,
    ToolExecutionContext, AVAILABLE_TOOLSETS, LIST_DEFAULT_LIMIT, LIST_MAX_LIMIT,
};
use crate::closed_loop_tools::ClosedLoopTools;
use crate::consent::ProjectDirectory;
use crate::data_security_tools::run_data_security_tool;
use crate::data_table_tools::run_data_table_tool;
use crate::docs_tools::{run_docs_tool, McpDocsReader};
use crate::oauth::{
    ClientAuthMethod, LiveAccessChecker, LiveUserAccess, McpOAuthScope, McpOAuthStore,
    McpOAuthTokenType, OAuthGrantRecord, RegisteredOAuthClient, StoredOAuthToken,
};
use crate::public_status_page_tools::run_public_status_page_tool;
use crate::server::{
    ApiKeyIdentity, ApiKeyVerifier, McpAuditEntry, McpAuditStore, ProjectEventAccessGuard,
};
use crate::setup_health_tool::run_setup_health_tool;
use crate::setup_tools::run_setup_tool;
use crate::telemetry_tools::run_telemetry_tool;
use crate::toolbox::Toolbox;
use crate::workflow_runs::McpWorkflowRuns;
use crate::workflow_tools::{is_workflow_tool, run_workflow_tool};

/// Default global permissions granted to project API keys (matching `ou-base-api`).
const API_KEY_GLOBAL_PERMISSIONS: [&str; 4] =
    ["Public", "User", "CurrentUser", "AuthenticatedRequest"];

/// Maximum column length of `"McpOAuthClient"."clientName"` and `"McpOAuthGrant"."name"`.
const MAX_OAUTH_NAME_LEN: usize = 100;

/// Extracts a restricted column name from a `PgService` RBAC select refusal message so
/// [`execute_read_with_column_retry`] can strip it and retry.
fn extract_restricted_column(error: &DbError) -> Option<String> {
    let msg = match error {
        DbError::NotAuthorized(m) | DbError::Forbidden(m) | DbError::BadData(m) => m.as_str(),
        _ => return None,
    };
    for marker in ["read column '", "Column '"] {
        if let Some(rest) = msg.split_once(marker).map(|(_, tail)| tail) {
            if let Some((col, _)) = rest.split_once('\'') {
                if !col.is_empty() {
                    return Some(col.to_owned());
                }
            }
        }
    }
    None
}

fn select_map(columns: &[String]) -> Option<Map<String, Value>> {
    if columns.is_empty() {
        return None;
    }
    let mut map = Map::with_capacity(columns.len());
    for col in columns {
        map.insert(col.clone(), Value::Bool(true));
    }
    Some(map)
}

fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

// ============================================================================
// 1. PgMcpBackend (McpToolBackend -> PgService)
// ============================================================================

/// PostgreSQL-backed [`McpToolBackend`] executing dynamic MCP tools through [`PgService`]
/// under the caller's [`InteractionProps`].
#[derive(Clone)]
pub struct PgMcpBackend {
    service: Arc<PgService>,
    auth_resolver: Option<Arc<dyn AuthResolver>>,
    api_client: Option<Arc<dyn McpApiClient>>,
    dashboard_base_url: Option<String>,
    server_products: Option<ServerProducts>,
    analytics: Option<Arc<AnalyticsApiState>>,
    docs_reader: Option<Arc<dyn McpDocsReader>>,
    code_tasks: Option<Arc<CodeTaskApiState>>,
    ai_outcomes: Option<Arc<dyn McpAiOutcomes>>,
    workflow_runs: Option<Arc<dyn McpWorkflowRuns>>,
    code_commits: Option<Arc<CodeHostCommits>>,
    code_readers: Option<Arc<ou_ai::code_task::RepositoryReaders>>,
}

impl fmt::Debug for PgMcpBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgMcpBackend")
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field("has_api_client", &self.api_client.is_some())
            .field("dashboard_base_url", &self.dashboard_base_url)
            .field("has_server_products", &self.server_products.is_some())
            .field("has_analytics", &self.analytics.is_some())
            .field("has_docs_reader", &self.docs_reader.is_some())
            .field("has_code_tasks", &self.code_tasks.is_some())
            .field("has_ai_outcomes", &self.ai_outcomes.is_some())
            .field("has_workflow_runs", &self.workflow_runs.is_some())
            .field("reads_code_commits", &self.code_commits.is_some())
            .field("reads_code_files", &self.code_readers.is_some())
            .finish()
    }
}

impl PgMcpBackend {
    /// Creates a PostgreSQL MCP tool backend backed by `service`.
    pub fn new(service: Arc<PgService>) -> Self {
        Self {
            service,
            auth_resolver: None,
            api_client: None,
            dashboard_base_url: None,
            server_products: None,
            analytics: None,
            docs_reader: None,
            code_tasks: None,
            ai_outcomes: None,
            workflow_runs: None,
            code_commits: None,
            code_readers: None,
        }
    }

    /// Creates a PostgreSQL MCP tool backend that also consults `auth_resolver` (e.g.
    /// `PgAuthResolver`) when assembling full caller [`InteractionProps`] (labels, block rows,
    /// owned-scope teams, billing plan, and edition standing).
    pub fn with_auth_resolver(
        service: Arc<PgService>,
        auth_resolver: Arc<dyn AuthResolver>,
    ) -> Self {
        Self {
            service,
            auth_resolver: Some(auth_resolver),
            api_client: None,
            dashboard_base_url: None,
            server_products: None,
            analytics: None,
            docs_reader: None,
            code_tasks: None,
            ai_outcomes: None,
            workflow_runs: None,
            code_commits: None,
            code_readers: None,
        }
    }

    /// The OneUptime API the tools that read the server's own routes call (the public status
    /// page tools): the app's router, in the same process.
    #[must_use]
    pub fn with_api_client(mut self, api_client: Arc<dyn McpApiClient>) -> Self {
        self.api_client = Some(api_client);
        self
    }

    /// The dashboard's address (`DashboardClientUrl`, such as `https://oneuptime.com/dashboard`),
    /// which a tool links what it recorded to.
    #[must_use]
    pub fn with_dashboard_base_url(mut self, dashboard_base_url: impl Into<String>) -> Self {
        self.dashboard_base_url = Some(dashboard_base_url.into());
        self
    }

    /// The products this server switches off (Admin Dashboard > Settings > Products): a tool of
    /// one that is off is refused. Without them, every product is on.
    #[must_use]
    pub fn with_server_products(mut self, server_products: ServerProducts) -> Self {
        self.server_products = Some(server_products);
        self
    }

    /// Reads what no route answers of the telemetry, such as what is normal for a metric at an
    /// hour of the week, in `analytics`, held to the caller as its routes hold them.
    #[must_use]
    pub fn with_analytics(mut self, analytics: Arc<AnalyticsApiState>) -> Self {
        self.analytics = Some(analytics);
        self
    }

    /// The Code product, as its own routes run it: what `start_code_task` asks AI in a
    /// repository with, held to what asking in Code is held to.
    #[must_use]
    pub fn with_code_tasks(mut self, code_tasks: Arc<CodeTaskApiState>) -> Self {
        self.code_tasks = Some(code_tasks);
        self
    }

    /// AI Results, as its own routes read it: what `get_ai_outcomes` reads, as its caller.
    #[must_use]
    pub fn with_ai_outcomes(mut self, ai_outcomes: Arc<dyn McpAiOutcomes>) -> Self {
        self.ai_outcomes = Some(ai_outcomes);
        self
    }

    /// The workflow service's way of starting a run by hand: what `trigger_workflow` starts
    /// one through, as its caller.
    #[must_use]
    pub fn with_workflow_runs(mut self, workflow_runs: Arc<dyn McpWorkflowRuns>) -> Self {
        self.workflow_runs = Some(workflow_runs);
        self
    }

    /// What repositories' histories are opened with: what `get_change_details` reads a change's
    /// commits through, from GitHub through the App and from any other host through its
    /// connection.
    #[must_use]
    pub fn with_code_commits(mut self, code_commits: Arc<CodeHostCommits>) -> Self {
        self.code_commits = Some(code_commits);
        self
    }

    /// What repositories' files are read with: what `search_code` and `read_code_file` read
    /// through, GitHub's as the GitHub App and every other's through its connection.
    #[must_use]
    pub fn with_code_readers(mut self, readers: Arc<ou_ai::code_task::RepositoryReaders>) -> Self {
        self.code_readers = Some(readers);
        self
    }

    /// OneUptime AI's read-only tools, run as the caller on this backend's service and routes.
    fn toolbox(&self) -> Toolbox<'_> {
        Toolbox {
            service: &self.service,
            auth: self.auth_resolver.as_deref(),
            api: self.api_client.as_deref(),
            analytics: self.analytics.as_deref(),
            products: self.server_products.as_ref(),
            dashboard_base_url: self.dashboard_base_url.as_deref(),
            code_commits: self.code_commits.as_deref(),
            code_readers: self.code_readers.as_deref(),
        }
    }

    /// The closed-loop tools, run as the caller on this backend's service and routes.
    fn closed_loop_tools(&self) -> ClosedLoopTools<'_> {
        ClosedLoopTools {
            service: &self.service,
            auth: self.auth_resolver.as_deref(),
            api: self.api_client.as_deref(),
            dashboard_base_url: self.dashboard_base_url.as_deref(),
            products: self.server_products.as_ref(),
            code_tasks: self.code_tasks.as_deref(),
            ai_outcomes: self.ai_outcomes.as_deref(),
            workflow_runs: self.workflow_runs.as_deref(),
        }
    }

    /// The docs `search_docs` and `read_docs` read: this server's own (the app hands it the
    /// docs reader of `ou-frontend-host`). Without them, the two say this server has none.
    #[must_use]
    pub fn with_docs_reader(mut self, docs_reader: Arc<dyn McpDocsReader>) -> Self {
        self.docs_reader = Some(docs_reader);
        self
    }

    async fn build_interaction_props(
        &self,
        tool: &McpToolDescriptor,
        ctx: &ToolExecutionContext,
    ) -> Result<InteractionProps, String> {
        if matches!(tool.access, McpToolAccess::Public)
            && ctx.project_id.is_none()
            && ctx.user_id.is_none()
            && !ctx.is_master_admin
        {
            return Ok(InteractionProps::public());
        }

        if ctx.is_master_admin {
            let mut props = InteractionProps::master_admin(ctx.user_id.clone());
            props.tenant_id = ctx.project_id.as_deref().map(str::to_ascii_lowercase);
            props.is_read_only_credential = !ctx.can_write;
            props.api_key_name = ctx.mcp_client_name.clone();
            if let Some(resolver) = &self.auth_resolver {
                props.is_enterprise_edition = resolver.is_enterprise_edition().await;
            }
            return Ok(props);
        }

        let Some(project_id_raw) = ctx.project_id.as_deref() else {
            return Err("Project context is required for this tool.".to_owned());
        };
        let project_id = project_id_raw.trim().to_ascii_lowercase();

        if tool.is_mutating() && !ctx.can_write {
            return Err("Read-only credentials cannot execute mutating tools.".to_owned());
        }

        // OAuth delegated user path
        if let Some(user_id_raw) = ctx.user_id.as_deref() {
            let user_id = user_id_raw.trim().to_ascii_lowercase();
            let mut props = InteractionProps::for_user(user_id.clone(), Some(project_id.clone()));
            props.is_read_only_credential = !ctx.can_write;
            props.mcp_client_name = ctx.mcp_client_name.clone();

            if let Some(resolver) = &self.auth_resolver {
                props.is_enterprise_edition = resolver.is_enterprise_edition().await;
                if let Ok(global) = resolver.get_user_global_permissions(&user_id).await {
                    props.user_global_access_permission = Some(global);
                }
                if let Ok(Some(tenant)) = resolver
                    .get_user_tenant_permissions(&user_id, &project_id)
                    .await
                {
                    props
                        .user_tenant_access_permission
                        .insert(project_id.clone(), tenant);
                }
                if let Ok(team_ids) = resolver.get_user_team_ids(&user_id, &project_id).await {
                    props.user_team_ids = team_ids;
                }
                if let Ok(Some(plan)) = resolver.get_current_plan(&project_id).await {
                    props.current_plan = Some(plan.plan);
                    props.is_subscription_unpaid = plan.is_subscription_unpaid;
                } else if let Ok(Some(project)) = resolver.get_project(&project_id).await {
                    props.current_plan = project.current_plan;
                    props.is_subscription_unpaid = project.is_subscription_unpaid;
                }
            } else {
                let mut tenant_map = HashMap::new();
                tenant_map.insert(
                    project_id.clone(),
                    UserTenantAccessPermission {
                        permissions: ctx.permissions.clone(),
                        is_sso_sign_in_awaited: false,
                    },
                );
                props.user_tenant_access_permission = tenant_map;
                props.user_global_access_permission = Some(UserGlobalAccessPermission {
                    project_ids: vec![project_id],
                    global_permissions: vec![
                        "Public".to_owned(),
                        "User".to_owned(),
                        "CurrentUser".to_owned(),
                        "AuthenticatedRequest".to_owned(),
                    ],
                });
            }
            return Ok(props);
        }

        // Project API Key path
        let mut props = InteractionProps::public();
        props.user_type = UserType::Api;
        props.tenant_id = Some(project_id.clone());
        props.is_read_only_credential = !ctx.can_write;
        props.api_key_name = ctx.mcp_client_name.clone();
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![project_id.clone()],
            global_permissions: API_KEY_GLOBAL_PERMISSIONS
                .iter()
                .map(|s| (*s).to_owned())
                .collect(),
        });
        // The key's own rows, as on the API: a grant limited to labels reaches the records that
        // carry them, and a block takes away what it names.
        props.user_tenant_access_permission.insert(
            project_id.clone(),
            UserTenantAccessPermission {
                permissions: ctx.permissions.clone(),
                is_sso_sign_in_awaited: false,
            },
        );
        if let Some(resolver) = &self.auth_resolver {
            props.is_enterprise_edition = resolver.is_enterprise_edition().await;
            if let Ok(Some(plan)) = resolver.get_current_plan(&project_id).await {
                props.current_plan = Some(plan.plan);
                props.is_subscription_unpaid = plan.is_subscription_unpaid;
            } else if let Ok(Some(project)) = resolver.get_project(&project_id).await {
                props.current_plan = project.current_plan;
                props.is_subscription_unpaid = project.is_subscription_unpaid;
            }
        }
        Ok(props)
    }

    fn default_select_columns(
        table: &ou_schema_ir::PgTableDescriptor,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
    ) -> Vec<String> {
        if let Some(explicit) = arguments.get("select").and_then(Value::as_object) {
            let cols: Vec<String> = explicit
                .iter()
                .filter(|(_, v)| v.as_bool() == Some(true))
                .map(|(k, _)| k.clone())
                .collect();
            if !cols.is_empty() {
                return cols;
            }
        }
        if !tool.readable_columns.is_empty() {
            return tool.readable_columns.clone();
        }
        table
            .columns()
            .iter()
            .filter(|c| !c.read_permissions().is_empty())
            .map(|c| c.name.to_owned())
            .collect()
    }
}

/// What OneUptime asks a person before in every mode, held before a tool writes a record
/// (`AlwaysAskWrites.ts`).
impl PgMcpBackend {
    /// `refuseWriteThatAsksAPerson`: refuses a write that makes such a change, with why and the
    /// page where the person makes it. A write that could make none reads nothing.
    async fn refuse_write_that_asks_a_person(
        &self,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<(), String> {
        let Some(table_name) = tool.table_name.as_deref() else {
            return Ok(());
        };
        let operation = tool.operation;
        let written = extract_written(table_name, operation, arguments);
        let mut changes = find_always_ask_changes(table_name, operation, &written, None);
        if changes.is_empty() {
            return Ok(());
        }
        let props = self.build_interaction_props(tool, ctx).await?;
        let record_id = arguments
            .get("id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        let compared = compared_columns(table_name);
        // Judged again by what the record holds now. One the caller may not read, or that could
        // not be read, stays judged as before: refused, never changed unseen.
        if operation != McpOperation::Create && !compared.is_empty() {
            let stored = self.read_as(&props, table_name, record_id, &compared).await;
            changes = find_always_ask_changes(table_name, operation, &written, stored.as_ref());
        }
        for found in changes {
            let is_asked = match found.change.only_when {
                None | Some(AlwaysAskCondition::SomethingReadsWhatItHides) => true,
                Some(AlwaysAskCondition::CriticalIssuesPage) => {
                    self.do_critical_issues_page(&props).await
                }
            };
            if !is_asked {
                continue;
            }
            let page = self
                .always_ask_page(&props, found, &written, record_id)
                .await;
            return Err(asks_in_every_mode_refusal(
                found.change,
                &tool.name,
                page.as_deref(),
            ));
        }
        Ok(())
    }

    /// `columns` of a record, read as the caller; `None` when they may not read it.
    async fn read_as(
        &self,
        props: &InteractionProps,
        table_name: &str,
        id: Option<Uuid>,
        columns: &[&str],
    ) -> Option<Map<String, Value>> {
        let table = find_table(table_name)?;
        let select: Map<String, Value> = std::iter::once("_id")
            .chain(columns.iter().copied())
            .map(|column| (column.to_owned(), Value::Bool(true)))
            .collect();
        self.service
            .find_one_by_id(table, id?, Some(&select), props)
            .await
            .ok()
            .flatten()
            .filter(|row| row.contains_key("_id"))
    }

    /// Whether the project's Data Security pages someone for a Critical issue, read as the
    /// caller: it does where that cannot be read, and a project without the setting pages nobody.
    async fn do_critical_issues_page(&self, props: &InteractionProps) -> bool {
        let Some(table) = find_table("DataSecuritySetting") else {
            return true;
        };
        let select = select_map(&[
            "raiseAlertsForCriticalIssues".to_owned(),
            "declareIncidentsForCriticalIssues".to_owned(),
        ]);
        let found = self
            .service
            .find_by(table, Map::new(), select.as_ref(), None, 0, 1, props, false)
            .await;
        match found {
            Ok(found) => found.rows.first().is_some_and(do_critical_issues_page),
            Err(_) => true,
        }
    }

    /// The address of the page where the person makes the change (`readPageUrl`); `None` where
    /// the dashboard's, or the record the page is of, is not known.
    async fn always_ask_page(
        &self,
        props: &InteractionProps,
        found: AlwaysAskWriteFound,
        written: &Map<String, Value>,
        record_id: Option<Uuid>,
    ) -> Option<String> {
        let dashboard = self.dashboard_base_url.as_deref()?.trim_end_matches('/');
        let project = props.normalized_tenant_id()?;
        let table_name = found.record.table_name;
        let store = if !found.record.page.is_of_a_store() {
            None
        } else if table_name == "DataStore" {
            record_id.map(|id| id.to_string())
        } else {
            let names_its_store = find_table(table_name)
                .is_some_and(|table| table.columns().iter().any(|c| c.name == "dataStoreId"));
            let columns: &[&str] = if names_its_store {
                &["dataStoreId"]
            } else {
                &[]
            };
            let record = self.read_as(props, table_name, record_id, columns).await;
            let named = [record.as_ref(), Some(written)]
                .into_iter()
                .flatten()
                .filter_map(|columns| ou_db_pg::relation_id::read(columns.get("dataStoreId")?))
                .find_map(|id| Uuid::parse_str(&id).ok())
                .map(|id| id.to_string());
            named
        };
        let record = record_id.map(|id| id.to_string());
        let path = found
            .record
            .page
            .path(record.as_deref(), store.as_deref())?;
        Some(format!("{dashboard}/{project}/{path}"))
    }
}

#[async_trait]
impl McpToolBackend for PgMcpBackend {
    async fn execute_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, String> {
        self.run_tool(catalog, tool, arguments, ctx)
            .await
            .map_err(|failure| failure.message)
    }

    async fn execute_tool_reporting_status(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        // A closed-loop tool's refusal keeps the status code Node gave it (`OneUptimeApiError`).
        if let Some(result) = self
            .closed_loop_tools()
            .run(&tool.name, ctx, arguments)
            .await
        {
            return result;
        }
        // So does a refusal of one of OneUptime AI's tools.
        if let Some(result) = self.toolbox().run(&tool.name, ctx, arguments).await {
            return result;
        }
        // A telemetry tool reads its analytics route, and a refusal keeps the status code and the
        // answer that route gave, as Node's `OneUptimeApiError` did.
        if tool.is_analytics {
            if let Some(result) =
                run_telemetry_tool(self.api_client.as_deref(), tool, ctx, arguments).await
            {
                return result;
            }
        }
        // Setup Health reads its route too, and a refusal keeps the route's status code and answer.
        if let Some(result) =
            run_setup_health_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }
        // So does a table's freshness.
        if let Some(result) =
            run_data_table_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }
        // So does a setup action's.
        if let Some(result) =
            run_setup_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }
        // So does a Data Security action's.
        if let Some(result) =
            run_data_security_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }
        // Every other tool: a record tool's and a workflow tool's refusals keep the status code
        // and the answer of the route that makes their read or write (#14640).
        self.run_tool(catalog, tool, arguments, ctx).await
    }
}

impl PgMcpBackend {
    /// Runs `tool` as [`McpToolBackend::execute_tool`] describes. A refusal of a record's read or
    /// write, of an acknowledge, a resolve or a note keeps the status code and the answer of the
    /// route that makes it: Node's tools went through those routes, and `buildErrorResult` gave
    /// the agent both, with what the status means.
    async fn run_tool(
        &self,
        catalog: &McpCatalog,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        self.refuse_write_that_asks_a_person(tool, arguments, ctx)
            .await?;

        // Built-in discovery & helper tools
        match tool.name.as_str() {
            "oneuptime_help" => {
                return Ok(json!({
                    "server": "OneUptime MCP Server",
                    "toolsets": AVAILABLE_TOOLSETS,
                    "totalTools": catalog.total_tool_count()
                }));
            }
            "oneuptime_list_resources" => {
                return Ok(catalog.list_resources_answer());
            }
            "oneuptime_describe_resource" => {
                return catalog
                    .describe_resource_answer(arguments)
                    .map_err(McpToolFailure::from);
            }
            "oneuptime_whoami" => {
                let mut projects: Vec<Value> = Vec::new();
                if let Some(project_table) = find_table("Project") {
                    if let Ok(props) = self.build_interaction_props(tool, ctx).await {
                        let mut q = Map::new();
                        if let Some(ref pid) = ctx.project_id {
                            q.insert("_id".to_owned(), Value::String(pid.clone()));
                        }
                        let sel: Map<String, Value> = [
                            ("_id".to_owned(), Value::Bool(true)),
                            ("name".to_owned(), Value::Bool(true)),
                        ]
                        .into_iter()
                        .collect();
                        if let Ok(found) = self
                            .service
                            .find_by(project_table, q, Some(&sel), None, 0, 10, &props, false)
                            .await
                        {
                            for row in found.rows {
                                if let Some(pid) = row.get("_id").and_then(Value::as_str) {
                                    let pname =
                                        row.get("name").and_then(Value::as_str).unwrap_or("");
                                    projects.push(json!({
                                        "projectId": pid,
                                        "projectName": pname,
                                    }));
                                }
                            }
                        }
                    }
                }
                if projects.is_empty() {
                    if let Some(ref pid) = ctx.project_id {
                        projects.push(json!({
                            "projectId": pid,
                            "projectName": "",
                        }));
                    }
                }
                let mut res = json!({
                    "success": true,
                    "operation": "oneuptime_whoami",
                    "projects": projects,
                    "projectId": ctx.project_id,
                    "userId": ctx.user_id,
                    "canWrite": ctx.can_write,
                    "mcpClientId": ctx.mcp_client_id,
                    "mcpClientName": ctx.mcp_client_name,
                    "hasDelegationToken": ctx.delegation_token.is_some(),
                    "message": "Authenticated with OneUptime."
                });
                if ctx.is_oauth {
                    if let Some(obj) = res.as_object_mut() {
                        obj.insert("authentication".to_owned(), json!("oauth"));
                        obj.insert(
                            "client".to_owned(),
                            json!(ctx.mcp_client_name.as_deref().unwrap_or("")),
                        );
                        obj.insert(
                            "access".to_owned(),
                            json!(if ctx.can_write {
                                "read-and-write"
                            } else {
                                "read-only"
                            }),
                        );
                        obj.insert(
                            "signedInAs".to_owned(),
                            json!({
                                "email": ctx.user_email.as_deref().unwrap_or(""),
                                "name": ctx.user_name.as_deref().unwrap_or(""),
                            }),
                        );
                    }
                }
                return Ok(res);
            }
            _ => {}
        }

        // This server's docs, searched and read without credentials (DocsTools).
        if let Some(result) =
            run_docs_tool(self.docs_reader.as_deref(), &tool.name, arguments).await
        {
            return result.map_err(McpToolFailure::from);
        }

        // What a public status page shows, from its own routes, without credentials.
        if let Some(result) = run_public_status_page_tool(
            &self.service,
            self.api_client.as_deref(),
            &tool.name,
            arguments,
        )
        .await
        {
            return result.map_err(McpToolFailure::from);
        }

        // Acknowledge, resolve and notes of incidents and alerts, and moves in a list, as the
        // caller through `PgService` (WorkflowTools, MoveInList).
        if is_workflow_tool(&tool.name) {
            let props = self.build_interaction_props(tool, ctx).await?;
            if let Some(result) = run_workflow_tool(
                &self.service,
                &props,
                ctx.project_id.as_deref(),
                ctx.is_oauth,
                &tool.name,
                arguments,
            )
            .await
            {
                return result;
            }
        }

        // A deployment or another change, recorded through the change events' route as the
        // caller (ClosedLoopTools, #14465).
        if let Some(result) = self
            .closed_loop_tools()
            .run(&tool.name, ctx, arguments)
            .await
        {
            return result;
        }

        // The project's Setup Health findings, from their route, as the caller (WorkflowTools'
        // get_setup_health).
        if let Some(result) =
            run_setup_health_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }

        // Whether a watched table is fresh, from Data Observability's route, as the caller
        // (WorkflowTools' get_data_table_freshness).
        if let Some(result) =
            run_data_table_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }

        // Ask AI's setup actions, one call each, from their route, as the person signed in
        // (SetupTools).
        if let Some(result) =
            run_setup_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }

        // Ask AI's Data Security actions and their two reads, one call each, from their route
        // (DataSecurityTools).
        if let Some(result) =
            run_data_security_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return result;
        }

        // Logs, metrics, spans and the other telemetry, from the model's analytics route, as the
        // caller (#14465).
        if let Some(result) =
            run_telemetry_tool(self.api_client.as_deref(), tool, ctx, arguments).await
        {
            return result;
        }

        // A tool with neither a table nor a handler above did nothing, and says so (#14465).
        let Some(ref table_name) = tool.table_name else {
            return Err(McpToolFailure::from(not_run_message(&tool.name)));
        };

        let table = find_table(table_name).ok_or_else(|| {
            format!("Table '{table_name}' is not a PostgreSQL model supported by PgMcpBackend")
        })?;
        let props = self.build_interaction_props(tool, ctx).await?;

        match tool.operation {
            McpOperation::Create => {
                let mut data = extract_create_data(table_name, arguments)
                    .ok_or_else(|| "data object is required".to_owned())?;
                // An incident's or an alert's owners, beside its fields: the create asks whether
                // the caller may add them before anything is saved (#8198).
                let owners = extract_owners_on_create(table_name, arguments)?;
                if let (Some(tenant_col), Some(project_id)) = (table.tenant_column, &ctx.project_id)
                {
                    data.entry(tenant_col.to_owned())
                        .or_insert_with(|| Value::String(project_id.clone()));
                }
                let mut create_by = CreateBy::new(data, props);
                create_by.misc_data_props = owners;
                let created = self
                    .service
                    .create_with(table, create_by)
                    .await
                    .map_err(|error| McpToolFailure::of_refusal(&error))?;
                Ok(Value::Object(created.record))
            }
            McpOperation::Read => {
                let id_str = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_owned())?;
                let id = Uuid::parse_str(id_str)
                    .map_err(|_| format!("Invalid UUID '{id_str}' for {table_name}"))?;
                let initial_select = Self::default_select_columns(table, tool, arguments);
                let service = Arc::clone(&self.service);
                let props_cloned = props.clone();
                let (row, stripped) =
                    execute_read_with_column_retry_reporting_status(initial_select, |cols| {
                        let service = Arc::clone(&service);
                        let props = props_cloned.clone();
                        let tbl_name = table_name.clone();
                        async move {
                            let sel = select_map(&cols);
                            match service
                                .find_one_by_id(table, id, sel.as_ref(), &props)
                                .await
                            {
                                Ok(Some(row)) => Ok(Value::Object(row)),
                                Ok(None) => {
                                    Err(BackendReadError::Refused(McpToolFailure::of_refusal(
                                        &DbError::NotFound(format!("{tbl_name} '{id}' not found")),
                                    )))
                                }
                                Err(err) => {
                                    if let Some(col) = extract_restricted_column(&err) {
                                        Err(BackendReadError::RestrictedColumn(col))
                                    } else {
                                        Err(BackendReadError::Refused(McpToolFailure::of_refusal(
                                            &err,
                                        )))
                                    }
                                }
                            }
                        }
                    })
                    .await?;
                Ok(json!({ "data": row, "strippedColumns": stripped }))
            }
            McpOperation::List => {
                let limit = arguments
                    .get("limit")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(LIST_DEFAULT_LIMIT)
                    .clamp(1, LIST_MAX_LIMIT);
                let skip = arguments
                    .get("skip")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .unwrap_or(0);
                let query = arguments
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let sort = arguments.get("sort").and_then(Value::as_object).cloned();
                let initial_select = Self::default_select_columns(table, tool, arguments);
                let service = Arc::clone(&self.service);
                let props_cloned = props.clone();
                let (result_val, stripped) =
                    execute_read_with_column_retry_reporting_status(initial_select, |cols| {
                        let service = Arc::clone(&service);
                        let props = props_cloned.clone();
                        let query = query.clone();
                        let sort = sort.clone();
                        async move {
                            let sel = select_map(&cols);
                            match service
                                .find_by(
                                    table,
                                    query.clone(),
                                    sel.as_ref(),
                                    sort.as_ref(),
                                    skip as u64,
                                    limit as u32,
                                    &props,
                                    false,
                                )
                                .await
                            {
                                Ok(found) => {
                                    let items: Vec<Value> =
                                        found.rows.into_iter().map(Value::Object).collect();
                                    let count = items.len();
                                    let total_count = service
                                        .count_by(table, query.clone(), None, &props, false)
                                        .await
                                        .map(|c| c.count as usize)
                                        .unwrap_or(count);
                                    let has_more = skip.saturating_add(count) < total_count;
                                    Ok(json!({
                                        "success": true,
                                        "operation": "list",
                                        "resourceType": table.table_name,
                                        "data": items,
                                        "count": count,
                                        "returnedCount": count,
                                        "totalCount": total_count,
                                        "hasMore": has_more,
                                        "limit": limit,
                                        "skip": skip
                                    }))
                                }
                                Err(err) => {
                                    if let Some(col) = extract_restricted_column(&err) {
                                        Err(BackendReadError::RestrictedColumn(col))
                                    } else {
                                        Err(BackendReadError::Refused(McpToolFailure::of_refusal(
                                            &err,
                                        )))
                                    }
                                }
                            }
                        }
                    })
                    .await?;
                if stripped.is_empty() {
                    Ok(result_val)
                } else {
                    let mut obj = result_val.as_object().cloned().unwrap_or_default();
                    obj.insert("strippedColumns".to_owned(), json!(stripped));
                    Ok(Value::Object(obj))
                }
            }
            McpOperation::Count => {
                let query = arguments
                    .get("query")
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                let counted = self
                    .service
                    .count_by(table, query, None, &props, false)
                    .await
                    .map_err(|error| McpToolFailure::of_refusal(&error))?;
                Ok(json!({ "count": counted.count }))
            }
            McpOperation::Update => {
                let id_str = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_owned())?;
                let id = Uuid::parse_str(id_str)
                    .map_err(|_| format!("Invalid UUID '{id_str}' for {table_name}"))?;
                let patch = extract_update_data(arguments)
                    .ok_or_else(|| "data object is required".to_owned())?;
                let updated = self
                    .service
                    .update_one_by_id(table, id, patch, None, &props)
                    .await
                    .map_err(|error| McpToolFailure::of_refusal(&error))?;
                if updated == 0 {
                    return Err(McpToolFailure::of_refusal(&DbError::NotFound(format!(
                        "{table_name} '{id}' not found"
                    ))));
                }
                let sel = select_map(&Self::default_select_columns(table, tool, arguments));
                if let Ok(Some(row)) = self
                    .service
                    .find_one_by_id(table, id, sel.as_ref(), &props)
                    .await
                {
                    Ok(Value::Object(row))
                } else {
                    Ok(json!({ "_id": id.to_string(), "updated": true }))
                }
            }
            McpOperation::Delete => {
                let id_str = arguments
                    .get("id")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "id is required".to_owned())?;
                let id = Uuid::parse_str(id_str)
                    .map_err(|_| format!("Invalid UUID '{id_str}' for {table_name}"))?;
                let deleted = self
                    .service
                    .delete_one_by_id(table, id, false, &props)
                    .await
                    .map_err(|error| McpToolFailure::of_refusal(&error))?;
                if deleted == 0 {
                    return Err(McpToolFailure::of_refusal(&DbError::NotFound(format!(
                        "{table_name} '{id}' not found"
                    ))));
                }
                Ok(json!({ "deleted": true, "id": id.to_string() }))
            }
            McpOperation::Custom => Err(McpToolFailure::from(not_run_message(&tool.name))),
        }
    }
}

// ============================================================================
// 2. PgApiKeyVerifier (ApiKeyVerifier -> AuthResolver / PgAuthResolver)
// ============================================================================

/// PostgreSQL-backed [`ApiKeyVerifier`] delegating legacy API key verification to
/// [`ou_base_api::AuthResolver`] (such as `PgAuthResolver`).
#[derive(Clone)]
pub struct PgApiKeyVerifier {
    resolver: Arc<dyn AuthResolver>,
}

impl fmt::Debug for PgApiKeyVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgApiKeyVerifier").finish_non_exhaustive()
    }
}

impl PgApiKeyVerifier {
    /// Creates a PostgreSQL API key verifier backed by `resolver`.
    pub fn new(resolver: Arc<dyn AuthResolver>) -> Self {
        Self { resolver }
    }
}

#[async_trait]
impl ApiKeyVerifier for PgApiKeyVerifier {
    async fn verify_api_key(&self, raw_key: &str) -> Option<ApiKeyIdentity> {
        let key_uuid = Uuid::parse_str(raw_key.trim()).ok()?;
        let resolved = self.resolver.resolve_api_key(key_uuid).await.ok()??;
        match resolved {
            ResolvedApiKey::Master { .. } => Some(ApiKeyIdentity {
                project_id: None,
                key_name: MASTER_API_KEY_AUDIT_NAME.to_owned(),
                permissions: Vec::new(),
                can_write: true,
                is_master_admin: true,
            }),
            ResolvedApiKey::Project {
                project_id,
                api_key_name,
                permissions,
                is_read_only,
                ..
            } => {
                // Reject API keys belonging to missing or blocked projects.
                let project = self.resolver.get_project(&project_id).await.ok()??;
                if project.is_blocked {
                    return None;
                }
                Some(ApiKeyIdentity {
                    project_id: Some(project_id),
                    key_name: api_key_name,
                    permissions: permissions.permissions,
                    can_write: !is_read_only,
                    is_master_admin: false,
                })
            }
        }
    }
}

/// [`ProjectEventAccessGuard`] over the live `"Project"` row, read through the shared
/// [`AuthResolver`] on every subscription and webhook change (`ProjectService.isProjectBlocked`):
/// a blocked project, a project that is gone, or a project whose row cannot be read is refused,
/// as Node refused it.
///
/// An API key of a project whose plan has no API keys never reaches the guard: the
/// [`AuthResolver`] that [`PgApiKeyVerifier`] asks refuses such a key itself
/// (`PlanCutoffCredentialAccess.getRefusal`), so the guard has no plan refusal of its own.
#[derive(Clone)]
pub struct PgProjectEventAccessGuard {
    resolver: Arc<dyn AuthResolver>,
}

impl fmt::Debug for PgProjectEventAccessGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgProjectEventAccessGuard")
            .finish_non_exhaustive()
    }
}

impl PgProjectEventAccessGuard {
    /// A guard reading projects through `resolver`.
    pub fn new(resolver: Arc<dyn AuthResolver>) -> Self {
        Self { resolver }
    }
}

#[async_trait]
impl ProjectEventAccessGuard for PgProjectEventAccessGuard {
    async fn is_project_blocked(&self, project_id: &str) -> bool {
        match self.resolver.get_project(project_id.trim()).await {
            Ok(Some(project)) => project.is_blocked,
            Ok(None) => true,
            Err(error) => {
                tracing::warn!(%error, project_id, "MCP events: the project could not be read, so it is treated as blocked.");
                true
            }
        }
    }

    async fn api_key_plan_cutoff_refusal(&self, _project_id: &str) -> Option<String> {
        None
    }
}

// ============================================================================
// 3. PgLiveAccessChecker (LiveAccessChecker -> PostgreSQL + AuthResolver)
// ============================================================================

/// Uncached PostgreSQL-backed [`LiveAccessChecker`] evaluating live user standing, project
/// status, accepted project membership, `AuthorizeMcpClient` team block rows, and SSO freshness.
#[derive(Clone)]
pub struct PgLiveAccessChecker {
    pool: PgPool,
    resolver: Arc<dyn AuthResolver>,
}

impl fmt::Debug for PgLiveAccessChecker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgLiveAccessChecker")
            .finish_non_exhaustive()
    }
}

impl PgLiveAccessChecker {
    /// Creates an uncached PostgreSQL live access checker using `pool` and `resolver`.
    pub fn new(pool: PgPool, resolver: Arc<dyn AuthResolver>) -> Self {
        Self { pool, resolver }
    }
}

#[async_trait]
impl LiveAccessChecker for PgLiveAccessChecker {
    async fn check_live_access(
        &self,
        user_id: &str,
        project_id: &str,
        sso: Option<&SsoEvidence>,
    ) -> Result<Option<LiveUserAccess>, String> {
        let Ok(user_uuid) = Uuid::parse_str(user_id.trim()) else {
            return Ok(None);
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return Ok(None);
        };

        // 1. Live uncached User lookup
        let user_row: Option<(String, Option<String>, bool, bool)> = sqlx::query_as(
            r#"
            SELECT email, name, "isBlocked", "isDisabled"
            FROM "User"
            WHERE _id = $1
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(user_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to query User: {e}"))?;

        let Some((user_email, user_name, user_blocked, user_disabled)) = user_row else {
            return Ok(None);
        };
        let user_active = !user_blocked && !user_disabled;

        // 2. Live uncached Project lookup
        let project_row: Option<(bool, bool)> = sqlx::query_as(
            r#"
            SELECT p."isBlocked",
                EXISTS (
                    SELECT 1 FROM "TeamMember" m
                    WHERE m."projectId" = p._id
                      AND m."userId" = $2
                      AND m."hasAcceptedInvitation" = true
                      AND m."deletedAt" IS NULL
                )
            FROM "Project" p
            WHERE p._id = $1
              AND p."deletedAt" IS NULL
            "#,
        )
        .bind(project_uuid)
        .bind(user_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to query Project: {e}"))?;

        let Some((project_blocked, has_membership)) = project_row else {
            return Ok(None);
        };
        let project_active = !project_blocked;

        // 3. What they hold there. Membership is read above, from the database, as well: a
        // permission set kept from while they were a member never stands in for one that has
        // gone (`ProjectMembership.isMember`).
        let tenant_perms = if has_membership {
            self.resolver
                .get_user_tenant_permissions(&user_uuid.to_string(), &project_uuid.to_string())
                .await
                .map_err(|e| format!("failed to load tenant permissions: {e}"))?
        } else {
            None
        };

        let (is_project_member, has_authorize_mcp_permission, permissions) = match tenant_perms {
            None => (false, false, Vec::new()),
            Some(tp) => {
                // Every project member may authorize MCP clients UNLESS one of their teams
                // holds a block row on `AuthorizeMcpClient`: labels on it count for nothing, as
                // a grant has none for them to select.
                let mcp_blocked = tp
                    .permissions
                    .iter()
                    .any(|row| row.is_block_row() && row.permission == "AuthorizeMcpClient");
                (true, !mcp_blocked, tp.permissions)
            }
        };

        // 4. The SSO sign-in, where the project or the server asks for one
        let sso_fresh = self
            .resolver
            .is_sso_satisfied_by(&user_uuid.to_string(), &project_uuid.to_string(), sso)
            .await
            .map_err(|e| format!("failed to check the SSO sign-in: {e}"))?;

        Ok(Some(LiveUserAccess {
            user_id: user_uuid.to_string(),
            user_email,
            user_name: user_name.unwrap_or_default(),
            user_active,
            is_project_member,
            project_active,
            has_authorize_mcp_permission,
            sso_fresh,
            permissions,
        }))
    }
}

// ============================================================================
// 4. PgProjectDirectory (ProjectDirectory -> PostgreSQL "Project")
// ============================================================================

/// PostgreSQL-backed [`ProjectDirectory`] reading project names from Node's `"Project"` table.
#[derive(Debug, Clone)]
pub struct PgProjectDirectory {
    pool: PgPool,
}

impl PgProjectDirectory {
    /// Creates a PostgreSQL project directory backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl ProjectDirectory for PgProjectDirectory {
    async fn project_names(&self, project_ids: &[String]) -> Result<Vec<(String, String)>, String> {
        let uuids: Vec<Uuid> = project_ids
            .iter()
            .filter_map(|raw| Uuid::parse_str(raw.trim()).ok())
            .collect();
        if uuids.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"
            SELECT _id, name
            FROM "Project"
            WHERE _id = ANY($1)
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(&uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("failed to query Project names: {e}"))?;

        Ok(rows
            .into_iter()
            .map(|(id, name)| (id.to_string(), name.unwrap_or_default()))
            .collect())
    }
}

// ============================================================================
// 5. PgMcpOAuthStore (McpOAuthStore -> "McpOAuthClient" / "McpOAuthGrant" / "McpOAuthToken")
// ============================================================================

/// PostgreSQL-backed [`McpOAuthStore`] over Node's `"McpOAuthClient"`, `"McpOAuthGrant"`,
/// and `"McpOAuthToken"` tables.
#[derive(Debug, Clone)]
pub struct PgMcpOAuthStore {
    pool: PgPool,
}

impl PgMcpOAuthStore {
    /// Creates a PostgreSQL MCP OAuth store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Returns the underlying PostgreSQL connection pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }
}

#[async_trait]
impl McpOAuthStore for PgMcpOAuthStore {
    async fn insert_client(
        &self,
        client: &RegisteredOAuthClient,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let client_uuid = Uuid::parse_str(&client.client_id)
            .map_err(|_| format!("invalid client UUID '{}'", client.client_id))?;
        let redirect_uris_json = Value::Array(
            client
                .redirect_uris
                .iter()
                .map(|uri| Value::String(uri.clone()))
                .collect(),
        );
        let client_name = truncate_chars(&client.client_name, MAX_OAUTH_NAME_LEN);
        let client_uri = client.client_uri.as_deref().map(|u| truncate_chars(u, 500));

        sqlx::query(
            r#"
            INSERT INTO "McpOAuthClient" (
                _id,
                version,
                "clientName",
                "clientUri",
                "redirectUris",
                "tokenEndpointAuthMethod",
                "clientSecretHash",
                "lastUsedAt"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(client_uuid)
        .bind(client_name)
        .bind(client_uri)
        .bind(redirect_uris_json)
        .bind(client.token_endpoint_auth_method.as_db_str())
        .bind(client.client_secret_hash.as_deref())
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to insert McpOAuthClient: {e}"))?;

        Ok(())
    }

    async fn find_client(&self, client_id: &str) -> Result<Option<RegisteredOAuthClient>, String> {
        let Ok(client_uuid) = Uuid::parse_str(client_id.trim()) else {
            // Non-UUID client_id (e.g. CIMD HTTPS URL) is never in McpOAuthClient.
            return Ok(None);
        };
        let row: Option<(Uuid, String, Option<String>, Value, String, Option<String>)> =
            sqlx::query_as(
                r#"
                SELECT
                    _id,
                    "clientName",
                    "clientUri",
                    "redirectUris",
                    "tokenEndpointAuthMethod",
                    "clientSecretHash"
                FROM "McpOAuthClient"
                WHERE _id = $1
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(client_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(|e| format!("failed to query McpOAuthClient: {e}"))?;

        let Some((id, client_name, client_uri, redirect_uris_val, auth_method_str, secret_hash)) =
            row
        else {
            return Ok(None);
        };

        let redirect_uris: Vec<String> = redirect_uris_val
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let token_endpoint_auth_method =
            ClientAuthMethod::parse_db_str(&auth_method_str).unwrap_or(ClientAuthMethod::None);

        Ok(Some(RegisteredOAuthClient {
            client_id: id.to_string(),
            client_name,
            client_uri,
            redirect_uris,
            token_endpoint_auth_method,
            client_secret_hash: secret_hash,
            is_cimd: false,
        }))
    }

    /// The grant is pending until its client collects the tokens, so it lapses with the code
    /// (`createPendingGrant`); collecting them, and every refresh, moves its end on.
    async fn create_grant_with_code(
        &self,
        grant: &OAuthGrantRecord,
        code_hash: &str,
        code: &StoredOAuthToken,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        let grant_uuid = Uuid::parse_str(&grant.grant_id)
            .map_err(|_| format!("invalid grant UUID '{}'", grant.grant_id))?;
        let project_uuid = Uuid::parse_str(&grant.project_id)
            .map_err(|_| format!("invalid project UUID '{}'", grant.project_id))?;
        let user_uuid = Uuid::parse_str(&grant.user_id)
            .map_err(|_| format!("invalid user UUID '{}'", grant.user_id))?;
        let sso = grant.sso.as_ref();
        let scope_str = McpOAuthScope::format_list(&grant.scopes);
        let grant_name = truncate_chars(&grant.client_name, MAX_OAUTH_NAME_LEN);
        let client_id = truncate_chars(&grant.client_id, 500);
        let resource = truncate_chars(&grant.resource, 500);

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("failed to begin OAuth grant transaction: {e}"))?;

        sqlx::query(
            r#"
            INSERT INTO "McpOAuthGrant" (
                _id,
                version,
                "projectId",
                "userId",
                name,
                "clientId",
                scope,
                resource,
                "expiresAt",
                "ssoProviderType",
                "ssoProviderId",
                "ssoExpiresAt"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11)
            "#,
        )
        .bind(grant_uuid)
        .bind(project_uuid)
        .bind(user_uuid)
        .bind(grant_name)
        .bind(client_id)
        .bind(scope_str)
        .bind(resource)
        .bind(code.expires_at)
        .bind(sso.map(|sso| sso.provider_type.as_str()))
        .bind(sso.and_then(|sso| Uuid::parse_str(sso.provider_id.as_deref()?).ok()))
        .bind(sso.map(|sso| sso.expires_at))
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert McpOAuthGrant: {e}"))?;

        let token_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "McpOAuthToken" (
                _id,
                version,
                "mcpOAuthGrantId",
                "tokenType",
                "tokenHash",
                "expiresAt",
                "codeChallenge",
                "redirectUri"
            )
            VALUES ($1, 1, $2, $3, $4, $5, $6, $7)
            "#,
        )
        .bind(token_id)
        .bind(grant_uuid)
        .bind(code.token_type.as_db_str())
        .bind(code_hash)
        .bind(code.expires_at)
        .bind(code.code_challenge.as_deref())
        .bind(code.redirect_uri.as_deref())
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert McpOAuthToken (authorization_code): {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("failed to commit OAuth grant transaction: {e}"))?;

        Ok(())
    }

    async fn find_live_token(
        &self,
        token_hash: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(StoredOAuthToken, OAuthGrantRecord)>, String> {
        let row = sqlx::query(
            r#"
            SELECT
                t."tokenType",
                t."redirectUri",
                t."codeChallenge",
                t."expiresAt",
                t."consumedAt",
                g._id,
                g."clientId",
                g.name,
                g."userId",
                g."projectId",
                g.scope,
                g.resource,
                g."ssoProviderType",
                g."ssoProviderId",
                g."ssoExpiresAt",
                g."createdAt"
            FROM "McpOAuthToken" t
            INNER JOIN "McpOAuthGrant" g
                ON g._id = t."mcpOAuthGrantId"
            WHERE t."tokenHash" = $1
              AND t."tokenType" = $2
              AND t."deletedAt" IS NULL
              AND g."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(token_hash)
        .bind(token_type.as_db_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| format!("failed to query McpOAuthToken: {e}"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let read = || -> Result<(StoredOAuthToken, OAuthGrantRecord), sqlx::Error> {
            let grant = read_grant(&row)?;
            let raw_type: String = row.try_get("tokenType")?;
            let token = StoredOAuthToken {
                token_type: McpOAuthTokenType::parse_db_str(&raw_type).unwrap_or(token_type),
                grant_id: grant.grant_id.clone(),
                redirect_uri: row.try_get("redirectUri")?,
                code_challenge: row.try_get("codeChallenge")?,
                expires_at: row.try_get("expiresAt")?,
                consumed_at: row.try_get("consumedAt")?,
                revoked: false,
            };
            Ok((token, grant))
        };
        read()
            .map(Some)
            .map_err(|e| format!("failed to read McpOAuthToken: {e}"))
    }

    async fn consume_auth_code(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let res = sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "consumedAt" = $2,
                "updatedAt" = NOW()
            WHERE "tokenHash" = $1
              AND "tokenType" = 'authorization_code'
              AND "consumedAt" IS NULL
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(token_hash)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to consume McpOAuthToken auth code: {e}"))?;

        Ok(res.rows_affected() > 0)
    }

    async fn delete_expired_token(&self, token_hash: &str) -> Result<(), String> {
        sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "deletedAt" = NOW(),
                "updatedAt" = NOW()
            WHERE "tokenHash" = $1
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(token_hash)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to delete expired McpOAuthToken: {e}"))?;
        Ok(())
    }

    async fn issue_token_pair(
        &self,
        grant_id: &str,
        claim_refresh_hash: Option<&str>,
        access_hash: &str,
        access_expires_at: DateTime<Utc>,
        refresh_hash: &str,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthGrantRecord>, String> {
        let Ok(grant_uuid) = Uuid::parse_str(grant_id.trim()) else {
            return Ok(None);
        };

        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("failed to begin issue_token_pair transaction: {e}"))?;

        let grant_row = sqlx::query(
            r#"
            SELECT _id, "clientId", name, "userId", "projectId", scope, resource,
                "ssoProviderType", "ssoProviderId", "ssoExpiresAt", "createdAt"
            FROM "McpOAuthGrant"
            WHERE _id = $1
              AND "deletedAt" IS NULL
            FOR UPDATE
            "#,
        )
        .bind(grant_uuid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| format!("failed to lock McpOAuthGrant: {e}"))?;

        let Some(grant_row) = grant_row else {
            tx.rollback()
                .await
                .map_err(|e| format!("failed to rollback transaction: {e}"))?;
            return Ok(None);
        };
        let grant =
            read_grant(&grant_row).map_err(|e| format!("failed to read McpOAuthGrant: {e}"))?;

        sqlx::query(
            r#"
            UPDATE "McpOAuthGrant"
            SET "activatedAt" = COALESCE("activatedAt", $2),
                "lastUsedAt" = $2,
                "expiresAt" = GREATEST("expiresAt", $3),
                "updatedAt" = NOW()
            WHERE _id = $1
            "#,
        )
        .bind(grant_uuid)
        .bind(now)
        .bind(refresh_expires_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to update McpOAuthGrant: {e}"))?;

        if let Some(refresh_to_claim) = claim_refresh_hash {
            sqlx::query(
                r#"
                UPDATE "McpOAuthToken"
                SET "consumedAt" = COALESCE("consumedAt", $2),
                    "updatedAt" = NOW()
                WHERE "tokenHash" = $1
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(refresh_to_claim)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("failed to mark refresh token consumed: {e}"))?;
        }

        let access_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "McpOAuthToken" (
                _id,
                version,
                "mcpOAuthGrantId",
                "tokenType",
                "tokenHash",
                "expiresAt"
            )
            VALUES ($1, 1, $2, 'access_token', $3, $4)
            "#,
        )
        .bind(access_id)
        .bind(grant_uuid)
        .bind(access_hash)
        .bind(access_expires_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert access token: {e}"))?;

        let refresh_id = Uuid::new_v4();
        sqlx::query(
            r#"
            INSERT INTO "McpOAuthToken" (
                _id,
                version,
                "mcpOAuthGrantId",
                "tokenType",
                "tokenHash",
                "expiresAt"
            )
            VALUES ($1, 1, $2, 'refresh_token', $3, $4)
            "#,
        )
        .bind(refresh_id)
        .bind(grant_uuid)
        .bind(refresh_hash)
        .bind(refresh_expires_at)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to insert refresh token: {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("failed to commit issue_token_pair transaction: {e}"))?;

        Ok(Some(grant))
    }

    async fn revoke_grant_family(&self, grant_id: &str, now: DateTime<Utc>) -> Result<(), String> {
        let Ok(grant_uuid) = Uuid::parse_str(grant_id.trim()) else {
            return Ok(());
        };
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(|e| format!("failed to begin revoke_grant_family transaction: {e}"))?;

        sqlx::query(
            r#"
            UPDATE "McpOAuthGrant"
            SET "deletedAt" = COALESCE("deletedAt", $2),
                "updatedAt" = NOW()
            WHERE _id = $1
            "#,
        )
        .bind(grant_uuid)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to revoke McpOAuthGrant: {e}"))?;

        sqlx::query(
            r#"
            UPDATE "McpOAuthToken"
            SET "deletedAt" = COALESCE("deletedAt", $2),
                "updatedAt" = NOW()
            WHERE "mcpOAuthGrantId" = $1
            "#,
        )
        .bind(grant_uuid)
        .bind(now)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("failed to revoke McpOAuthToken rows: {e}"))?;

        tx.commit()
            .await
            .map_err(|e| format!("failed to commit revoke_grant_family transaction: {e}"))?;

        Ok(())
    }

    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let earlier: Vec<Uuid> = sqlx::query_scalar(
            r#"
            SELECT _id
            FROM "McpOAuthGrant"
            WHERE "userId" = $1::uuid
              AND "projectId" = $2::uuid
              AND "clientId" = $3
              AND _id <> $4::uuid
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(&grant.user_id)
        .bind(&grant.project_id)
        .bind(&grant.client_id)
        .bind(&grant.grant_id)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| format!("failed to query earlier McpOAuthGrant rows: {e}"))?;
        for grant_id in earlier {
            self.revoke_grant_family(&grant_id.to_string(), now).await?;
        }
        Ok(())
    }
}

/// The grant a row of `"McpOAuthGrant"` holds. An SSO sign-in whose provider or end is not
/// written down is none (`McpOAuthGrantAccess.getSsoEvidence`); the grant's own creation is when
/// it was copied.
fn read_grant(row: &PgRow) -> Result<OAuthGrantRecord, sqlx::Error> {
    let provider_type: Option<String> = row.try_get("ssoProviderType")?;
    let provider_id: Option<Uuid> = row.try_get("ssoProviderId")?;
    let sso_expires_at: Option<DateTime<Utc>> = row.try_get("ssoExpiresAt")?;
    let captured_at: Option<DateTime<Utc>> = row.try_get("createdAt")?;
    let scope: String = row.try_get("scope")?;
    Ok(OAuthGrantRecord {
        grant_id: row.try_get::<Uuid, _>("_id")?.to_string(),
        client_id: row.try_get("clientId")?,
        client_name: row.try_get("name")?,
        user_id: row.try_get::<Uuid, _>("userId")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        scopes: McpOAuthScope::parse_list(&scope).0,
        resource: row.try_get("resource")?,
        sso: provider_type
            .filter(|kind| !kind.is_empty())
            .zip(sso_expires_at)
            .map(|(provider_type, expires_at)| SsoEvidence {
                provider_type,
                provider_id: provider_id.map(|id| id.to_string()),
                expires_at,
                captured_at,
            }),
        revoked: false,
    })
}

// ============================================================================
// 6. PgMcpAuditStore (McpAuditStore -> PostgreSQL ou_mcp_audit_log)
// ============================================================================

/// PostgreSQL-backed [`McpAuditStore`] persisting MCP tool invocations to `ou_mcp_audit_log`.
#[derive(Debug, Clone)]
pub struct PgMcpAuditStore {
    pool: PgPool,
}

impl PgMcpAuditStore {
    /// Creates a PostgreSQL MCP audit store backed by `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Ensures the `ou_mcp_audit_log` table and index exist (idempotent).
    pub async fn ensure_schema(&self) -> Result<(), String> {
        sqlx::query(
            r#"
            CREATE TABLE IF NOT EXISTS ou_mcp_audit_log (
                id uuid PRIMARY KEY,
                "timestamp" timestamptz NOT NULL,
                tool_name text NOT NULL,
                project_id text,
                user_id text,
                mcp_client_id text,
                mcp_client_name text,
                success boolean NOT NULL
            )
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to create ou_mcp_audit_log table: {e}"))?;

        sqlx::query(
            r#"
            CREATE INDEX IF NOT EXISTS idx_ou_mcp_audit_log_project_ts
            ON ou_mcp_audit_log (project_id, "timestamp" DESC)
            "#,
        )
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to create ou_mcp_audit_log index: {e}"))?;

        Ok(())
    }
}

#[async_trait]
impl McpAuditStore for PgMcpAuditStore {
    async fn record(&self, entry: &McpAuditEntry) -> Result<(), String> {
        sqlx::query(
            r#"
            INSERT INTO ou_mcp_audit_log (
                id,
                "timestamp",
                tool_name,
                project_id,
                user_id,
                mcp_client_id,
                mcp_client_name,
                success
            )
            VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
            "#,
        )
        .bind(Uuid::new_v4())
        .bind(entry.timestamp)
        .bind(&entry.tool_name)
        .bind(entry.project_id.as_deref())
        .bind(entry.user_id.as_deref())
        .bind(entry.mcp_client_id.as_deref())
        .bind(entry.mcp_client_name.as_deref())
        .bind(entry.success)
        .execute(&self.pool)
        .await
        .map_err(|e| format!("failed to insert ou_mcp_audit_log row: {e}"))?;
        Ok(())
    }

    async fn list(
        &self,
        project_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<McpAuditEntry>, String> {
        let lim = i64::try_from(limit.clamp(1, 1_000)).unwrap_or(100);
        #[allow(clippy::type_complexity)]
        let rows: Vec<(
            DateTime<Utc>,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            bool,
        )> = match project_id {
            Some(pid) => sqlx::query_as(
                r#"
                    SELECT
                        "timestamp",
                        tool_name,
                        project_id,
                        user_id,
                        mcp_client_id,
                        mcp_client_name,
                        success
                    FROM ou_mcp_audit_log
                    WHERE project_id = $1
                    ORDER BY "timestamp" DESC
                    LIMIT $2
                    "#,
            )
            .bind(pid)
            .bind(lim)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("failed to list ou_mcp_audit_log rows: {e}"))?,
            None => sqlx::query_as(
                r#"
                    SELECT
                        "timestamp",
                        tool_name,
                        project_id,
                        user_id,
                        mcp_client_id,
                        mcp_client_name,
                        success
                    FROM ou_mcp_audit_log
                    ORDER BY "timestamp" DESC
                    LIMIT $1
                    "#,
            )
            .bind(lim)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| format!("failed to list ou_mcp_audit_log rows: {e}"))?,
        };

        Ok(rows
            .into_iter()
            .map(
                |(
                    timestamp,
                    tool_name,
                    project_id,
                    user_id,
                    mcp_client_id,
                    mcp_client_name,
                    success,
                )| McpAuditEntry {
                    timestamp,
                    tool_name,
                    project_id,
                    user_id,
                    mcp_client_id,
                    mcp_client_name,
                    success,
                },
            )
            .collect())
    }
}
