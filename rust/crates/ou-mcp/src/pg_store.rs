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
use crate::oauth::{LiveAccessChecker, LiveUserAccess};
use crate::public_status_page_tools::run_public_status_page_tool;
use crate::server::{
    ApiKeyIdentity, ApiKeyVerificationError, ApiKeyVerifier, ProjectEventAccessGuard,
};
use crate::setup_health_tool::run_setup_health_tool;
use crate::setup_tools::run_setup_tool;
use crate::telemetry_tools::run_telemetry_tool;
use crate::toolbox::Toolbox;
use crate::workflow_runs::McpWorkflowRuns;
use crate::workflow_tools::{find_movable_list, is_workflow_tool, run_workflow_tool};

/// Default global permissions granted to project API keys (matching `ou-base-api`).
mod oauth_and_audit;

pub use oauth_and_audit::{PgMcpAuditStore, PgMcpOAuthStore};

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
    // Match `ou-db-pg`'s `column_select_refusal`:
    // "You do not have permissions to select on - <column>. ..."
    // (mirrors `SELECT_PERMISSION_ERROR_REGEX` in Node `OneUptimeApiService.ts`).
    const SELECT_REFUSAL_MARKER: &str = "permissions to select on";
    if let Some(at) = msg.find(SELECT_REFUSAL_MARKER) {
        let rest = msg[at + SELECT_REFUSAL_MARKER.len()..].trim_start();
        if let Some(after_dash) = rest.strip_prefix('-') {
            let after_dash = after_dash.trim_start();
            let end = after_dash
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(after_dash.len());
            if end > 0 {
                return Some(after_dash[..end].to_owned());
            }
        }
    }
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
    ) -> Result<InteractionProps, McpToolFailure> {
        if matches!(tool.access, McpToolAccess::Public)
            && ctx.project_id.is_none()
            && ctx.user_id.is_none()
            && !ctx.is_master_admin
        {
            return Ok(InteractionProps::public());
        }

        if let Some((status, ref message)) = ctx.api_key_refusal {
            return Err(McpToolFailure::from_api(
                format!("API request failed: {status} - {message}"),
                status,
                json!({ "message": message }),
            ));
        }

        if tool.is_mutating() && !ctx.can_write {
            return Err(McpToolFailure::from(
                "Read-only credentials cannot execute mutating tools.".to_owned(),
            ));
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
            return Err(McpToolFailure::from(
                "Project context is required for this tool.".to_owned(),
            ));
        };
        let project_id = project_id_raw.trim().to_ascii_lowercase();

        // OAuth delegated user path
        if let Some(user_id_raw) = ctx.user_id.as_deref() {
            let user_id = user_id_raw.trim().to_ascii_lowercase();
            let mut props = InteractionProps::for_user(user_id.clone(), Some(project_id.clone()));
            props.is_read_only_credential = !ctx.can_write;
            props.mcp_client_name = ctx.mcp_client_name.clone();

            if let Some(resolver) = &self.auth_resolver {
                props.is_enterprise_edition = resolver.is_enterprise_edition().await;
                let global = resolver
                    .get_user_global_permissions(&user_id)
                    .await
                    .map_err(|err| McpToolFailure::of_refusal(&err))?;
                props.user_global_access_permission = Some(global);
                if let Some(tenant) = resolver
                    .get_user_tenant_permissions(&user_id, &project_id)
                    .await
                    .map_err(|err| McpToolFailure::of_refusal(&err))?
                {
                    props
                        .user_tenant_access_permission
                        .insert(project_id.clone(), tenant);
                }
                props.user_team_ids = resolver
                    .get_user_team_ids(&user_id, &project_id)
                    .await
                    .map_err(|err| McpToolFailure::of_refusal(&err))?;
                if let Some(plan) = resolver
                    .get_current_plan(&project_id)
                    .await
                    .map_err(|err| McpToolFailure::of_refusal(&err))?
                {
                    props.current_plan = Some(plan.plan);
                    props.is_subscription_unpaid = plan.is_subscription_unpaid;
                } else if let Some(project) = resolver
                    .get_project(&project_id)
                    .await
                    .map_err(|err| McpToolFailure::of_refusal(&err))?
                {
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
            if let Some(plan) = resolver
                .get_current_plan(&project_id)
                .await
                .map_err(|err| McpToolFailure::of_refusal(&err))?
            {
                props.current_plan = Some(plan.plan);
                props.is_subscription_unpaid = plan.is_subscription_unpaid;
            } else if let Some(project) = resolver
                .get_project(&project_id)
                .await
                .map_err(|err| McpToolFailure::of_refusal(&err))?
            {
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

    /// Pre-filters the tool's candidate select columns through `RbacEngine::without_unreadable_columns`
    /// (matching Node `OneUptimeApiService.ts` `readableColumnsOnly: true`) so least-privilege
    /// callers do not hit 403 select refusals on models with restricted columns (e.g. `Project`,
    /// `Monitor`, `Probe`, `CodeRepository`).
    fn readable_select_columns(
        &self,
        table: &ou_schema_ir::PgTableDescriptor,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Vec<String> {
        let raw_cols = Self::default_select_columns(table, tool, arguments);
        let Some(sel) = select_map(&raw_cols) else {
            return raw_cols;
        };
        let filtered = self
            .service
            .rbac()
            .without_unreadable_columns(table, &sel, props);
        let kept: Vec<String> = raw_cols
            .into_iter()
            .filter(|col| filtered.contains_key(col))
            .collect();
        if kept.is_empty() {
            vec!["_id".to_owned()]
        } else {
            kept
        }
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
    ) -> Result<(), McpToolFailure> {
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
            return Err(McpToolFailure::from(asks_in_every_mode_refusal(
                found.change,
                &tool.name,
                page.as_deref(),
            )));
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
        self.run_tool(catalog, tool, arguments, ctx).await
    }
}

impl PgMcpBackend {
    /// Dispatches custom (non-CRUD) MCP tools to their domain handlers (closed-loop,
    /// OneUptime AI toolbox, telemetry, Setup Health, Data Observability, Setup actions,
    /// and Data Security actions), preserving each downstream route's status code and
    /// message (`OneUptimeApiError`, #14465, #16448).
    async fn dispatch_custom_tool(
        &self,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
    ) -> Option<Result<Value, McpToolFailure>> {
        // A deployment or another change, recorded through the change events' route as the
        // caller (ClosedLoopTools, #14465).
        if let Some(result) = self
            .closed_loop_tools()
            .run(&tool.name, ctx, arguments)
            .await
        {
            return Some(result);
        }
        // OneUptime AI's toolbox tools.
        if let Some(result) = self.toolbox().run(&tool.name, ctx, arguments).await {
            return Some(result);
        }
        // A telemetry tool reads its analytics route, and a refusal keeps the status code and the
        // answer that route gave, as Node's `OneUptimeApiError` did.
        if tool.is_analytics {
            if let Some(result) =
                run_telemetry_tool(self.api_client.as_deref(), tool, ctx, arguments).await
            {
                return Some(result);
            }
        }
        // The project's Setup Health findings, from their route, as the caller.
        if let Some(result) =
            run_setup_health_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return Some(result);
        }
        // Whether a watched table is fresh, from Data Observability's route, as the caller.
        if let Some(result) =
            run_data_table_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return Some(result);
        }
        // Ask AI's setup actions, one call each, from their route, as the person signed in.
        if let Some(result) =
            run_setup_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return Some(result);
        }
        // Ask AI's Data Security actions and their two reads, one call each, from their route.
        if let Some(result) =
            run_data_security_tool(self.api_client.as_deref(), ctx, &tool.name, arguments).await
        {
            return Some(result);
        }
        // Telemetry fallback for non-analytics-flagged telemetry tools.
        if !tool.is_analytics {
            if let Some(result) =
                run_telemetry_tool(self.api_client.as_deref(), tool, ctx, arguments).await
            {
                return Some(result);
            }
        }
        None
    }

    /// Refuses non-root MCP writes against any table whose server product(s) are switched off
    /// (`ProductWriteRefusal`, #7479).
    async fn assert_record_table_is_on_for_write(
        &self,
        table_name: &str,
        props: &InteractionProps,
    ) -> Result<(), McpToolFailure> {
        if props.is_root {
            return Ok(());
        }
        if let Some(products) = self
            .server_products
            .as_ref()
            .or_else(|| self.service.server_products())
        {
            products
                .assert_record_table_is_on(table_name)
                .await
                .map_err(|error| McpToolFailure::of_refusal(&error))?;
        }
        Ok(())
    }

    fn workflow_tool_record_table(
        tool_name: &str,
        arguments: &Map<String, Value>,
    ) -> Option<&'static str> {
        match tool_name {
            "acknowledge_incident" | "resolve_incident" => Some("IncidentStateTimeline"),
            "add_incident_note" => {
                if arguments.get("visibility").and_then(Value::as_str) == Some("public") {
                    Some("IncidentPublicNote")
                } else {
                    Some("IncidentInternalNote")
                }
            }
            "acknowledge_alert" | "resolve_alert" => Some("AlertStateTimeline"),
            "add_alert_note" => Some("AlertInternalNote"),
            "oneuptime_move_in_list" => arguments
                .get("resource")
                .and_then(Value::as_str)
                .and_then(find_movable_list)
                .map(|list| list.table.table_name),
            _ => None,
        }
    }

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
                return self.run_whoami(tool, ctx).await;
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
            if let Some(target_table) = Self::workflow_tool_record_table(&tool.name, arguments) {
                self.assert_record_table_is_on_for_write(target_table, &props)
                    .await?;
            }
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

        if let Some(result) = self.dispatch_custom_tool(tool, arguments, ctx).await {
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
                self.assert_record_table_is_on_for_write(table.table_name, &props)
                    .await?;
                self.run_create_operation(table, table_name, arguments, ctx, props)
                    .await
            }
            McpOperation::Read => {
                self.run_read_operation(table, table_name, tool, arguments, &props)
                    .await
            }
            McpOperation::List => {
                self.run_list_operation(table, tool, arguments, &props)
                    .await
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
                self.assert_record_table_is_on_for_write(table.table_name, &props)
                    .await?;
                self.run_update_operation(table, table_name, tool, arguments, &props)
                    .await
            }
            McpOperation::Delete => {
                self.assert_record_table_is_on_for_write(table.table_name, &props)
                    .await?;
                self.run_delete_operation(table, table_name, arguments, &props)
                    .await
            }
            McpOperation::Custom => Err(McpToolFailure::from(not_run_message(&tool.name))),
        }
    }

    async fn run_whoami(
        &self,
        tool: &McpToolDescriptor,
        ctx: &ToolExecutionContext,
    ) -> Result<Value, McpToolFailure> {
        let props = self.build_interaction_props(tool, ctx).await?;
        let mut projects: Vec<Value> = Vec::new();
        if let Some(project_table) = find_table("Project") {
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
            match self
                .service
                .find_by(project_table, q, Some(&sel), None, 0, 10, &props, false)
                .await
            {
                Ok(found) => {
                    for row in found.rows {
                        if let Some(pid) = row.get("_id").and_then(Value::as_str) {
                            let pname = row.get("name").and_then(Value::as_str).unwrap_or("");
                            projects.push(json!({
                                "projectId": pid,
                                "projectName": pname,
                            }));
                        }
                    }
                }
                Err(err @ DbError::PaymentRequired(_)) => {
                    return Err(McpToolFailure::of_refusal(&err));
                }
                Err(_) => {}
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
        Ok(res)
    }

    async fn run_create_operation(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        table_name: &str,
        arguments: &Map<String, Value>,
        ctx: &ToolExecutionContext,
        props: InteractionProps,
    ) -> Result<Value, McpToolFailure> {
        let mut data = extract_create_data(table_name, arguments)
            .ok_or_else(|| "data object is required".to_owned())?;
        // An incident's or an alert's owners, beside its fields: the create asks whether
        // the caller may add them before anything is saved (#8198).
        let owners = extract_owners_on_create(table_name, arguments)?;
        if let (Some(tenant_col), Some(project_id)) = (table.tenant_column, &ctx.project_id) {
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

    async fn run_read_operation(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        table_name: &str,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Value, McpToolFailure> {
        let id_str = arguments
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "id is required".to_owned())?;
        let id = Uuid::parse_str(id_str)
            .map_err(|_| format!("Invalid UUID '{id_str}' for {table_name}"))?;
        let initial_select = self.readable_select_columns(table, tool, arguments, props);
        let service = Arc::clone(&self.service);
        let props_cloned = props.clone();
        let table_name_owned = table_name.to_owned();
        let (row, stripped) =
            execute_read_with_column_retry_reporting_status(initial_select, |cols| {
                let service = Arc::clone(&service);
                let props = props_cloned.clone();
                let tbl_name = table_name_owned.clone();
                async move {
                    let sel = select_map(&cols);
                    match service
                        .find_one_by_id(table, id, sel.as_ref(), &props)
                        .await
                    {
                        Ok(Some(row)) => Ok(Value::Object(row)),
                        Ok(None) => Err(BackendReadError::Refused(McpToolFailure::of_refusal(
                            &DbError::NotFound(format!("{tbl_name} '{id}' not found")),
                        ))),
                        Err(err) => {
                            if let Some(col) = extract_restricted_column(&err) {
                                Err(BackendReadError::RestrictedColumn(col))
                            } else {
                                Err(BackendReadError::Refused(McpToolFailure::of_refusal(&err)))
                            }
                        }
                    }
                }
            })
            .await?;
        Ok(json!({ "data": row, "strippedColumns": stripped }))
    }

    async fn run_list_operation(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Value, McpToolFailure> {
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
        let initial_select = self.readable_select_columns(table, tool, arguments, props);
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
                                Err(BackendReadError::Refused(McpToolFailure::of_refusal(&err)))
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

    async fn run_update_operation(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        table_name: &str,
        tool: &McpToolDescriptor,
        arguments: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Value, McpToolFailure> {
        let id_str = arguments
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "id is required".to_owned())?;
        let id = Uuid::parse_str(id_str)
            .map_err(|_| format!("Invalid UUID '{id_str}' for {table_name}"))?;
        let patch =
            extract_update_data(arguments).ok_or_else(|| "data object is required".to_owned())?;
        let updated = self
            .service
            .update_one_by_id(table, id, patch, None, props)
            .await
            .map_err(|error| McpToolFailure::of_refusal(&error))?;
        if updated == 0 {
            return Err(McpToolFailure::of_refusal(&DbError::NotFound(format!(
                "{table_name} '{id}' not found"
            ))));
        }
        let sel = select_map(&self.readable_select_columns(table, tool, arguments, props));
        if let Ok(Some(row)) = self
            .service
            .find_one_by_id(table, id, sel.as_ref(), props)
            .await
        {
            Ok(Value::Object(row))
        } else {
            Ok(json!({ "_id": id.to_string(), "updated": true }))
        }
    }

    async fn run_delete_operation(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        table_name: &str,
        arguments: &Map<String, Value>,
        props: &InteractionProps,
    ) -> Result<Value, McpToolFailure> {
        let id_str = arguments
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| "id is required".to_owned())?;
        let id = Uuid::parse_str(id_str)
            .map_err(|_| format!("Invalid UUID '{id_str}' for {table_name}"))?;
        let deleted = self
            .service
            .delete_one_by_id(table, id, false, props)
            .await
            .map_err(|error| McpToolFailure::of_refusal(&error))?;
        if deleted == 0 {
            return Err(McpToolFailure::of_refusal(&DbError::NotFound(format!(
                "{table_name} '{id}' not found"
            ))));
        }
        Ok(json!({ "deleted": true, "id": id.to_string() }))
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
        self.verify_api_key_detailed(raw_key).await.ok().flatten()
    }

    async fn verify_api_key_detailed(
        &self,
        raw_key: &str,
    ) -> Result<Option<ApiKeyIdentity>, ApiKeyVerificationError> {
        let Ok(key_uuid) = Uuid::parse_str(raw_key.trim()) else {
            return Ok(None);
        };
        let resolved = match self.resolver.resolve_api_key(key_uuid).await {
            Ok(Some(resolved)) => resolved,
            Ok(None) | Err(DbError::NotAuthenticated(_)) => return Ok(None),
            Err(DbError::PaymentRequired(msg)) => {
                return Err(ApiKeyVerificationError::PaymentRequired(msg));
            }
            Err(DbError::Forbidden(msg)) => {
                return Err(ApiKeyVerificationError::Blocked(msg));
            }
            Err(other) => {
                return Err(ApiKeyVerificationError::Internal(other.to_string()));
            }
        };
        match resolved {
            ResolvedApiKey::Master { .. } => Ok(Some(ApiKeyIdentity {
                project_id: None,
                key_name: MASTER_API_KEY_AUDIT_NAME.to_owned(),
                permissions: Vec::new(),
                can_write: true,
                is_master_admin: true,
            })),
            ResolvedApiKey::Project {
                project_id,
                api_key_name,
                permissions,
                is_read_only,
                ..
            } => {
                // Reject API keys belonging to missing or blocked projects.
                let project = match self.resolver.get_project(&project_id).await {
                    Ok(Some(project)) => project,
                    Ok(None) => return Ok(None),
                    Err(other) => {
                        return Err(ApiKeyVerificationError::Internal(other.to_string()));
                    }
                };
                if project.is_blocked {
                    return Err(ApiKeyVerificationError::Blocked(
                        "This project has been blocked.".to_owned(),
                    ));
                }
                Ok(Some(ApiKeyIdentity {
                    project_id: Some(project_id),
                    key_name: api_key_name,
                    permissions: permissions.permissions,
                    can_write: !is_read_only,
                    is_master_admin: false,
                }))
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_base_api::{ProjectAuthState, ProjectPlan, SsoCheckStatus, UserSessionClaims};
    use ou_db_pg::{UserGlobalAccessPermission, UserTenantAccessPermission};

    struct StubResolver {
        project: Result<Option<ProjectAuthState>, String>,
        api_key: Option<ResolvedApiKey>,
    }

    #[async_trait]
    impl AuthResolver for StubResolver {
        async fn resolve_api_key(&self, _id: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
            Ok(self.api_key.clone())
        }
        async fn resolve_user_session(&self, _raw: &str) -> Result<UserSessionClaims, DbError> {
            Err(DbError::Database("unused".into()))
        }
        async fn is_user_blocked(&self, _user_id: &str) -> Result<bool, DbError> {
            Ok(false)
        }
        async fn get_project(
            &self,
            _project_id: &str,
        ) -> Result<Option<ProjectAuthState>, DbError> {
            match &self.project {
                Ok(v) => Ok(v.clone()),
                Err(msg) => Err(DbError::Database(msg.clone())),
            }
        }
        async fn get_current_plan(
            &self,
            _project_id: &str,
        ) -> Result<Option<ProjectPlan>, DbError> {
            Ok(None)
        }
        async fn check_project_sso(
            &self,
            _user_id: &str,
            _project_id: &str,
            _headers: &axum::http::HeaderMap,
        ) -> Result<SsoCheckStatus, DbError> {
            Ok(SsoCheckStatus::Satisfied)
        }
        async fn get_user_global_permissions(
            &self,
            _user_id: &str,
        ) -> Result<UserGlobalAccessPermission, DbError> {
            Ok(UserGlobalAccessPermission {
                project_ids: Vec::new(),
                global_permissions: Vec::new(),
            })
        }
        async fn get_user_tenant_permissions(
            &self,
            _user_id: &str,
            _project_id: &str,
        ) -> Result<Option<UserTenantAccessPermission>, DbError> {
            Ok(None)
        }
        async fn get_user_team_ids(
            &self,
            _user_id: &str,
            _project_id: &str,
        ) -> Result<Vec<String>, DbError> {
            Ok(Vec::new())
        }
        async fn is_mcp_oauth_enabled(&self) -> bool {
            true
        }
        async fn verify_mcp_delegation(
            &self,
            _token: &str,
        ) -> Result<ou_base_api::McpDelegationClaims, DbError> {
            Err(DbError::NotAuthorized("unused".to_string()))
        }
    }

    #[tokio::test]
    async fn pg_store_helpers_api_key_verifier_and_event_guard_cover_edge_cases() {
        assert_eq!(
            extract_restricted_column(&DbError::NotAuthorized(
                "You do not have permissions to select on - paymentProviderCustomerId. You need one of these permissions: Project Owner.".to_string()
            )),
            Some("paymentProviderCustomerId".to_string())
        );
        assert_eq!(
            extract_restricted_column(&DbError::Forbidden(
                "not allowed to read column 'secretKey' on Monitor".to_string()
            )),
            Some("secretKey".to_string())
        );
        assert_eq!(
            extract_restricted_column(&DbError::BadData(
                "Column 'apiToken' is restricted".to_string()
            )),
            Some("apiToken".to_string())
        );
        assert_eq!(
            extract_restricted_column(&DbError::NotFound("gone".to_string())),
            None
        );
        assert_eq!(
            extract_restricted_column(&DbError::NotAuthorized("read column '' empty".to_string())),
            None
        );
        assert!(select_map(&[]).is_none());
        assert_eq!(select_map(&["name".to_string()]).map(|m| m.len()), Some(1));
        assert_eq!(truncate_chars("abcdef", 3), "abc");

        // PgProjectEventAccessGuard Debug, active, blocked, missing, DB error, plan cutoff
        let active_guard = PgProjectEventAccessGuard::new(Arc::new(StubResolver {
            project: Ok(Some(ProjectAuthState {
                project_id: "p1".to_string(),
                is_blocked: false,
                current_plan: None,
                is_subscription_unpaid: false,
                requires_sso: false,
            })),
            api_key: None,
        }));
        assert!(format!("{active_guard:?}").contains("PgProjectEventAccessGuard"));
        assert!(!active_guard.is_project_blocked("p1").await);
        assert!(active_guard
            .api_key_plan_cutoff_refusal("p1")
            .await
            .is_none());

        let blocked_guard = PgProjectEventAccessGuard::new(Arc::new(StubResolver {
            project: Ok(Some(ProjectAuthState {
                project_id: "p1".to_string(),
                is_blocked: true,
                current_plan: None,
                is_subscription_unpaid: false,
                requires_sso: false,
            })),
            api_key: None,
        }));
        assert!(blocked_guard.is_project_blocked("p1").await);

        let missing_guard = PgProjectEventAccessGuard::new(Arc::new(StubResolver {
            project: Ok(None),
            api_key: None,
        }));
        assert!(missing_guard.is_project_blocked("p1").await);

        let err_guard = PgProjectEventAccessGuard::new(Arc::new(StubResolver {
            project: Err("pg down".to_string()),
            api_key: None,
        }));
        assert!(err_guard.is_project_blocked("p1").await);

        // PgApiKeyVerifier Debug, invalid UUID, Master key, blocked project key
        let master_verifier = PgApiKeyVerifier::new(Arc::new(StubResolver {
            project: Ok(None),
            api_key: Some(ResolvedApiKey::Master {
                master_admin_user_id: None,
            }),
        }));
        assert!(format!("{master_verifier:?}").contains("PgApiKeyVerifier"));
        assert!(master_verifier.verify_api_key("not-a-uuid").await.is_none());
        let master_id = master_verifier
            .verify_api_key(&Uuid::new_v4().to_string())
            .await;
        assert!(master_id.is_some_and(|id| id.is_master_admin && id.can_write));

        let blocked_proj_verifier = PgApiKeyVerifier::new(Arc::new(StubResolver {
            project: Ok(Some(ProjectAuthState {
                project_id: "p1".to_string(),
                is_blocked: true,
                current_plan: None,
                is_subscription_unpaid: false,
                requires_sso: false,
            })),
            api_key: Some(ResolvedApiKey::Project {
                api_key_id: Uuid::new_v4().to_string(),
                project_id: "p1".to_string(),
                api_key_name: "BlockedKey".to_string(),
                permissions: UserTenantAccessPermission {
                    permissions: Vec::new(),
                    is_sso_sign_in_awaited: false,
                },
                is_read_only: false,
            }),
        }));
        assert!(blocked_proj_verifier
            .verify_api_key(&Uuid::new_v4().to_string())
            .await
            .is_none());
    }

    /// `A4-T8-01`: `PgMcpBackend` enforces `ServerProducts` `ProductWriteRefusal` on CRUD
    /// create/update/delete and workflow mutation tools while permitting read operations.
    #[tokio::test]
    async fn pg_mcp_backend_enforces_product_write_refusal_on_crud_and_workflow_tools(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let exec = Arc::new(ou_db_pg::InMemoryPgExecutor::new());
        let seed_service = Arc::new(PgService::new(
            exec.clone(),
            ou_db_pg::PgServiceConfig::default(),
        ));
        let server_products = ServerProducts::new(Arc::clone(&seed_service), "monitors", false);
        let service = Arc::new(
            PgService::new(exec, ou_db_pg::PgServiceConfig::default())
                .with_server_products(server_products.clone()),
        );
        let backend = PgMcpBackend::new(service).with_server_products(server_products);
        let catalog = McpCatalog::build_from_schema_ir();

        // Verify workflow tool table mapping.
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table("acknowledge_incident", &Map::new()),
            Some("IncidentStateTimeline")
        );
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table("resolve_incident", &Map::new()),
            Some("IncidentStateTimeline")
        );
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table("add_incident_note", &Map::new()),
            Some("IncidentInternalNote")
        );
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table("acknowledge_alert", &Map::new()),
            Some("AlertStateTimeline")
        );
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table("resolve_alert", &Map::new()),
            Some("AlertStateTimeline")
        );
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table("add_alert_note", &Map::new()),
            Some("AlertInternalNote")
        );
        assert_eq!(
            PgMcpBackend::workflow_tool_record_table(
                "oneuptime_move_in_list",
                json!({ "resource": "IncidentState" })
                    .as_object()
                    .ok_or("obj")?
            ),
            Some("IncidentState")
        );

        let ctx = ToolExecutionContext {
            project_id: Some(Uuid::new_v4().to_string()),
            user_id: Some(Uuid::new_v4().to_string()),
            is_master_admin: true,
            can_write: true,
            permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
            ..ToolExecutionContext::default()
        };

        let expected_inc_msg =
            ou_db_pg::server_products::product_off_message(ou_db_pg::server_products::OffProduct {
                product: ou_db_pg::server_products::ProductKey::Incidents,
                reason: ou_db_pg::server_products::ServerProductOffReason::SwitchedOff,
            });

        // Read operation (`list_incidents`) succeeds even though Incidents is switched off.
        let list_tool = catalog
            .find_tool("list_incidents")
            .ok_or("list_incidents tool")?;
        let list_res = backend
            .execute_tool(&catalog, list_tool, &Map::new(), &ctx)
            .await;
        assert!(
            list_res.is_ok(),
            "read must succeed when product is off: {list_res:?}"
        );

        // CRUD mutations (`create_incident`, `update_incident`, `delete_incident`) refused.
        for (name, args) in [
            ("create_incident", json!({ "data": { "title": "Outage" } })),
            (
                "update_incident",
                json!({ "id": Uuid::new_v4().to_string(), "data": { "title": "Updated" } }),
            ),
            (
                "delete_incident",
                json!({ "id": Uuid::new_v4().to_string() }),
            ),
        ] {
            let tool = catalog
                .find_tool(name)
                .ok_or_else(|| format!("missing tool {name}"))?;
            let err = backend
                .execute_tool(&catalog, tool, args.as_object().ok_or("args")?, &ctx)
                .await
                .err()
                .ok_or_else(|| format!("expected refusal for {name}"))?;
            assert_eq!(
                err,
                format!("API request failed: 403 - {expected_inc_msg}"),
                "{name}"
            );
        }

        // Workflow tools targeting Incidents or Alerts refused with product-off message.
        for (tool_name, args, product) in [
            (
                "acknowledge_incident",
                json!({ "incidentId": Uuid::new_v4().to_string() }),
                ou_db_pg::server_products::ProductKey::Incidents,
            ),
            (
                "add_incident_note",
                json!({ "incidentId": Uuid::new_v4().to_string(), "note": "x" }),
                ou_db_pg::server_products::ProductKey::Incidents,
            ),
            (
                "acknowledge_alert",
                json!({ "alertId": Uuid::new_v4().to_string() }),
                ou_db_pg::server_products::ProductKey::Alerts,
            ),
            (
                "oneuptime_move_in_list",
                json!({ "resource": "IncidentState", "id": Uuid::new_v4().to_string(), "order": 1 }),
                ou_db_pg::server_products::ProductKey::Incidents,
            ),
        ] {
            let tool = catalog
                .find_tool(tool_name)
                .ok_or_else(|| format!("missing workflow tool {tool_name}"))?;
            let err = backend
                .execute_tool(&catalog, tool, args.as_object().ok_or("args")?, &ctx)
                .await
                .err()
                .ok_or_else(|| format!("expected refusal for workflow tool {tool_name}"))?;
            let want = ou_db_pg::server_products::product_off_message(
                ou_db_pg::server_products::OffProduct {
                    product,
                    reason: ou_db_pg::server_products::ServerProductOffReason::SwitchedOff,
                },
            );
            assert_eq!(
                err,
                format!("API request failed: 403 - {want}"),
                "{tool_name}"
            );
        }

        Ok(())
    }
}
