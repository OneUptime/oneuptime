//! Who is calling an analytics route, derived as Node derives it.
//!
//! Node gives each analytics route its caller through
//! `UserMiddleware.getUserMiddleware`: the session, project or master API key,
//! or MCP delegation behind the request, the project it names
//! (`ProjectMiddleware.getProjectId`), and what that caller may do there, read
//! from the stores. A caller is never what the request's headers claim it is.
//!
//! Every route takes a [`RequestCaller`]: the request's headers, and the
//! state's [`CallerResolver`]. A route asks it for its caller with the
//! request's body, which can name the project, and the table it reads, whose
//! read scope the caller is narrowed to. ou-analytics-api ships
//! [`AuthenticatedCallers`], which resolves through ou-base-api's
//! [`resolve_caller`] and reads read scopes from Postgres
//! ([`ReadScopes`]).

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{ConnectInfo, FromRef, FromRequestParts, Query};
use axum::http::header::USER_AGENT;
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Request};
use ou_base_api::{resolve_caller, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy};
use ou_db_pg::{DbError, InteractionProps, UserPermission, UserTenantAccessPermission};
use ou_http_kit::content_negotiation::accepts_gzip;
use ou_schema_ir::ChTableDescriptor;
use ou_wire::HEADER_API_KEY;
use serde_json::Value;
use sqlx::PgPool;

use crate::in_process::Asker;
use crate::read_scope::{ReadScopes, ResourceScopeStore};
use crate::scope::{extract_api_key_from_headers, CallerContext, OperationKind};
use crate::{AnalyticsApiError, AnalyticsApiState};

/// Finds who is calling: the port of `UserMiddleware.getUserMiddleware`.
#[async_trait]
pub trait CallerResolver: Send + Sync {
    /// The caller behind the credentials `request` carries. `body` is the
    /// request's JSON body: its `projectId` names the project when nothing
    /// else does (`ProjectMiddleware.getProjectId`).
    async fn resolve_caller(
        &self,
        request: &Parts,
        body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError>;

    /// `caller`, with what it may reach of `table` for `op` filled in. A
    /// resolver whose callers carry their scopes already leaves them be.
    async fn scope_to_table(
        &self,
        caller: CallerContext,
        _table: &ChTableDescriptor,
        _op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Ok(caller)
    }

    /// Underlying PostgreSQL pool if this resolver is backed by Postgres.
    fn pg_pool(&self) -> Option<&PgPool> {
        None
    }
}

/// Resolves callers through ou-base-api's [`authenticate_request`], and reads
/// what their grants reach of each table from Postgres ([`ReadScopes`]).
#[derive(Clone)]
pub struct AuthenticatedCallers {
    resolver: Arc<dyn AuthResolver>,
    scopes: Arc<ReadScopes>,
}

impl AuthenticatedCallers {
    /// Tells callers apart with `resolver`, and looks up what their grants
    /// name in `store`.
    pub fn new(resolver: Arc<dyn AuthResolver>, store: Arc<dyn ResourceScopeStore>) -> Self {
        Self {
            resolver,
            scopes: Arc::new(ReadScopes::new(store)),
        }
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for AuthenticatedCallers {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthenticatedCallers")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl CallerResolver for AuthenticatedCallers {
    async fn resolve_caller(
        &self,
        request: &Parts,
        body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let mut headers = request.headers.clone();
        // Prometheus and Loki clients send the project API key as a bearer token
        // or a basic-auth password (`CompatibleQueryAuthorization`).
        if !headers.contains_key(HEADER_API_KEY) {
            if let Some(key) = extract_api_key_from_headers(&headers)
                .and_then(|key| HeaderValue::from_str(&key).ok())
            {
                headers.insert(HEADER_API_KEY, key);
            }
        }
        let Query(query_params) = Query::<HashMap<String, String>>::try_from_uri(&request.uri)
            .unwrap_or(Query(HashMap::new()));
        let input = AuthRequestInput {
            path_params: HashMap::new(),
            query_params,
            headers,
            body: body.and_then(Value::as_object).cloned(),
        };
        let props = resolve_caller(self.resolver.as_ref(), &input)
            .await
            .map_err(refused_by_auth)?;
        let mut caller = caller_of(&props);
        if caller.is_multi_tenant_query && !caller.is_root && !caller.is_master_admin {
            for project_id in &caller.allowed_project_ids {
                let resolved = match self.resolver.get_current_plan(project_id).await {
                    Ok(Some(plan)) => (Some(plan.plan), plan.is_subscription_unpaid),
                    Ok(None) => match self.resolver.get_project(project_id).await {
                        Ok(Some(proj)) => (proj.current_plan, proj.is_subscription_unpaid),
                        Ok(None) => (None, false),
                        Err(err) => {
                            tracing::warn!(
                                project_id = %project_id,
                                error = %err,
                                "failed to read project billing state for multi-tenant analytics query"
                            );
                            (None, false)
                        }
                    },
                    Err(err) => {
                        tracing::warn!(
                            project_id = %project_id,
                            error = %err,
                            "failed to read project billing plan for multi-tenant analytics query"
                        );
                        (None, false)
                    }
                };
                caller.project_plans.insert(project_id.clone(), resolved);
            }
        }
        Ok(caller)
    }

    async fn scope_to_table(
        &self,
        caller: CallerContext,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        self.scopes.scope_to_table(caller, table, op).await
    }

    fn pg_pool(&self) -> Option<&PgPool> {
        self.scopes.pg_pool()
    }
}

/// The refusal of who is calling, in its own status and words. A key that is no key is refused
/// as the route itself refuses a request, as every other resource's route does, and not by
/// `UserMiddleware`; a store that failed is the server's fault, and its words stay in the log.
fn refused_by_auth(refusal: AuthRefusal) -> AnalyticsApiError {
    match (refusal.refused_by, refusal.error) {
        (_, DbError::Database(message)) => AnalyticsApiError::Internal(message),
        (RefusedBy::ErrorHandler, DbError::BadData(message)) => AnalyticsApiError::BadData(message),
        (_, other) => AnalyticsApiError::Refused(other.exception_code(), other.to_string()),
    }
}

/// The caller `props` describe, in the terms the analytics checks read: what
/// its rows grant and block, and the rows themselves, project by project, for
/// a table's read scope to be worked out from ([`ReadScopes`]).
pub(crate) fn caller_of(props: &InteractionProps) -> CallerContext {
    let mut caller = CallerContext {
        tenant_id: props.normalized_tenant_id(),
        api_key: props.api_key_id.clone(),
        is_multi_tenant_query: props.is_multi_tenant_request,
        user_id: props.user_id.clone(),
        is_root: props.is_root,
        is_master_admin: props.is_master_admin,
        can_write: !props.is_read_only_credential,
        current_plan: props.current_plan,
        is_subscription_unpaid: props.is_subscription_unpaid,
        interaction_props: Some(props.clone()),
        ..CallerContext::default()
    };
    if props.is_multi_tenant_request {
        let mut projects: Vec<(&String, &UserTenantAccessPermission)> = props
            .user_tenant_access_permission
            .iter()
            .filter(|(_, access)| !access.is_sso_sign_in_awaited)
            .collect();
        projects.sort_by(|a, b| a.0.cmp(b.0));
        for (project_id, access) in projects {
            caller.allowed_project_ids.push(project_id.clone());
            // Each project's blocks are weighed in its own check, table by table.
            caller.permissions.extend(grants_of(&access.permissions).0);
            caller
                .permission_rows
                .insert(project_id.clone(), access.permissions.clone());
        }
    } else if let Some(tenant) = caller.tenant_id.clone() {
        if let Some(access) = props.tenant_access(&tenant) {
            let (granted, blocked) = grants_of(&access.permissions);
            caller.permissions = granted;
            caller.blocked_permissions = blocked;
            caller
                .permission_rows
                .insert(tenant, access.permissions.clone());
        }
    }
    caller
}

/// The permissions an allow row of `rows` grants, whatever labels or owners
/// narrow it, and those a block with no labels takes away
/// (`HeldPermissions.allowed` and `.blocked`).
fn grants_of(rows: &[UserPermission]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut granted = BTreeSet::new();
    let mut blocked = BTreeSet::new();
    for row in rows.iter().filter(|row| !row.permission.is_empty()) {
        if !row.is_block_permission {
            granted.insert(row.permission.clone());
        } else if row.label_ids.is_empty() {
            blocked.insert(row.permission.clone());
        }
    }
    (granted, blocked)
}

/// Who sent a route's request: [`RequestCaller::caller_for`] gives the
/// caller, narrowed to a table, or the refusal resolving it met, where the
/// route asks.
pub struct RequestCaller {
    request: Parts,
    /// Where the connection comes from, when the server was told.
    peer: Option<IpAddr>,
    callers: Arc<dyn CallerResolver>,
    pg_pool: Option<PgPool>,
    is_billing_enabled: bool,
}

impl RequestCaller {
    /// Whoever `headers` tell apart, as a request that carried them would be.
    pub(crate) fn of_headers(headers: HeaderMap, state: &AnalyticsApiState) -> Self {
        let (mut request, ()) = Request::new(()).into_parts();
        request.headers = headers;
        Self {
            request,
            peer: None,
            callers: Arc::clone(&state.callers),
            pg_pool: state.pg_pool().cloned(),
            is_billing_enabled: state.is_billing_enabled(),
        }
    }

    /// Who sent the request, with `body` (its JSON body, which can name the
    /// project), and what of `table` they may reach for `op`.
    pub async fn caller_for(
        &self,
        body: Option<&Value>,
        table: &ChTableDescriptor,
        op: OperationKind,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let caller = self.caller(body).await?;
        let mut scoped = self.callers.scope_to_table(caller, table, op).await?;
        scoped.is_billing_enabled = self.is_billing_enabled;
        Ok(scoped)
    }

    /// Who sent the request, with `body`, held to no table yet: for a route
    /// that weighs a list of permissions of its own.
    pub(crate) async fn caller(
        &self,
        body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        let mut caller = self.callers.resolve_caller(&self.request, body).await?;
        caller.is_billing_enabled = self.is_billing_enabled;
        Ok(caller)
    }

    /// The address the request came from, as the proxies the server trusts name it
    /// (`getClientIp`).
    pub(crate) fn client_ip(&self, state: &AnalyticsApiState) -> Option<String> {
        state.client_ip.resolve(&self.request.headers, self.peer)
    }

    /// What the program that sent the request calls itself.
    pub(crate) fn user_agent(&self) -> Option<String> {
        let name = self.request.headers.get(USER_AGENT)?;
        Some(String::from_utf8_lossy(name.as_bytes()).into_owned())
    }

    /// Whether the program that sent the request takes an answer compressed with gzip.
    pub(crate) fn accepts_gzip(&self) -> bool {
        accepts_gzip(&self.request.headers)
    }

    /// Underlying PostgreSQL pool if available from state or caller resolver.
    pub(crate) fn pg_pool(&self) -> Option<&PgPool> {
        self.pg_pool.as_ref().or_else(|| self.callers.pg_pool())
    }
}

/// A caller holds what its credentials may reach: nothing of it is printed.
impl fmt::Debug for RequestCaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestCaller").finish_non_exhaustive()
    }
}

/// On any router whose state holds the analytics state: its own, or one that adds to it.
impl<S> FromRequestParts<S> for RequestCaller
where
    Arc<AnalyticsApiState>: FromRef<S>,
    S: Send + Sync,
{
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        let state = Arc::<AnalyticsApiState>::from_ref(state);
        // What the caller is told apart by: the request line and headers.
        let (mut request, ()) = Request::new(()).into_parts();
        request.method = parts.method.clone();
        request.uri = parts.uri.clone();
        request.version = parts.version;
        request.headers = parts.headers.clone();
        if let Some(asker) = parts.extensions.get::<Asker>() {
            request.extensions.insert(asker.clone());
        }
        let peer = parts.extensions.get::<ConnectInfo<SocketAddr>>();
        Ok(Self {
            request,
            peer: peer.map(|ConnectInfo(address)| address.ip()),
            callers: Arc::clone(&state.callers),
            pg_pool: state.pg_pool().cloned(),
            is_billing_enabled: state.is_billing_enabled(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::PermissionScope;

    fn grant(permission: &str) -> UserPermission {
        UserPermission {
            permission: permission.to_string(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: None,
            team_id: None,
            team_name: None,
        }
    }

    fn access(rows: Vec<UserPermission>, awaiting_sso: bool) -> UserTenantAccessPermission {
        UserTenantAccessPermission {
            permissions: rows,
            is_sso_sign_in_awaited: awaiting_sso,
        }
    }

    #[test]
    fn every_allow_row_grants_and_only_blocks_with_no_labels_block() {
        let labelled = UserPermission {
            label_ids: vec!["l-1".to_string()],
            ..grant("ReadTelemetryServiceLog")
        };
        let owned = UserPermission {
            scope: Some(PermissionScope::Owned),
            ..grant("ReadTelemetryServiceTraces")
        };
        let labelled_block = UserPermission {
            is_block_permission: true,
            label_ids: vec!["l-2".to_string()],
            ..grant("ReadTelemetryServiceMetrics")
        };
        let block = UserPermission {
            is_block_permission: true,
            ..grant("DeleteLog")
        };
        let (granted, blocked) = grants_of(&[
            labelled,
            owned,
            labelled_block,
            block,
            grant(""),
            grant("ProjectMember"),
        ]);
        assert_eq!(
            granted.into_iter().collect::<Vec<_>>(),
            vec![
                "ProjectMember".to_string(),
                "ReadTelemetryServiceLog".to_string(),
                "ReadTelemetryServiceTraces".to_string()
            ]
        );
        assert_eq!(
            blocked.into_iter().collect::<Vec<_>>(),
            vec!["DeleteLog".to_string()]
        );
    }

    #[test]
    fn across_projects_each_project_keeps_its_own_rows() {
        let mut props = InteractionProps::for_user("u-1", None::<String>);
        props.is_multi_tenant_request = true;
        let block = UserPermission {
            is_block_permission: true,
            ..grant("ProjectMember")
        };
        props.user_tenant_access_permission.insert(
            "p-2".to_string(),
            access(vec![grant("ReadLog"), block.clone()], false),
        );
        props.user_tenant_access_permission.insert(
            "p-1".to_string(),
            access(vec![grant("ProjectMember")], false),
        );
        props
            .user_tenant_access_permission
            .insert("p-3".to_string(), access(vec![grant("ProjectOwner")], true));
        let caller = caller_of(&props);
        assert_eq!(caller.allowed_project_ids, vec!["p-1", "p-2"]);
        assert_eq!(
            caller.permissions.into_iter().collect::<Vec<_>>(),
            vec!["ProjectMember".to_string(), "ReadLog".to_string()]
        );
        assert!(caller.blocked_permissions.is_empty());
        assert_eq!(
            caller.permission_rows.get("p-2"),
            Some(&vec![grant("ReadLog"), block])
        );
        assert!(!caller.permission_rows.contains_key("p-3"));
    }

    #[test]
    fn a_project_caller_holds_what_its_project_grants() {
        let mut props = InteractionProps::for_user("u-1", Some("P-1"));
        let block = UserPermission {
            is_block_permission: true,
            ..grant("DeleteLog")
        };
        props.user_tenant_access_permission.insert(
            "p-1".to_string(),
            access(vec![grant("ReadLog"), block.clone()], false),
        );
        let caller = caller_of(&props);
        assert_eq!(caller.tenant_id.as_deref(), Some("p-1"));
        assert_eq!(
            caller.permissions.into_iter().collect::<Vec<_>>(),
            vec!["ReadLog".to_string()]
        );
        assert_eq!(
            caller.blocked_permissions.into_iter().collect::<Vec<_>>(),
            vec!["DeleteLog".to_string()]
        );
        assert_eq!(
            caller.permission_rows.get("p-1"),
            Some(&vec![grant("ReadLog"), block])
        );
        assert!(caller.allowed_project_ids.is_empty());

        // A request that names no project holds nothing.
        let nowhere = caller_of(&InteractionProps::for_user("u-3", None::<String>));
        assert!(nowhere.permissions.is_empty());
        assert!(nowhere.permission_rows.is_empty());

        // A project the caller holds nothing in grants nothing.
        let stranger = caller_of(&InteractionProps::for_user("u-2", Some("P-9")));
        assert_eq!(stranger.tenant_id.as_deref(), Some("p-9"));
        assert!(stranger.permissions.is_empty());
        assert!(stranger.blocked_permissions.is_empty());
        assert!(stranger.permission_rows.is_empty());
    }

    #[test]
    fn a_store_that_failed_is_not_explained_to_the_caller() {
        let by_middleware = |error| refused_by_auth(AuthRefusal::by_middleware(error));
        assert!(matches!(
            by_middleware(DbError::Database("connection refused".to_string())),
            AnalyticsApiError::Internal(_)
        ));
        assert!(matches!(
            by_middleware(DbError::NotAuthenticated("no".to_string())),
            AnalyticsApiError::Refused(ou_wire::ExceptionCode::NotAuthenticatedException, _)
        ));
    }

    #[tokio::test]
    async fn nothing_of_a_resolver_or_a_request_is_printed(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // A pool that never connects: nothing here reads the database.
        let pool =
            sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/none")?;
        let resolver = Arc::new(AuthenticatedCallers::new(
            Arc::new(ou_base_api::InMemoryAuthResolver::new(concat!(
                "jwt", "-", "secret"
            ))),
            Arc::new(crate::read_scope::PgResourceScopeStore::new(pool)),
        ));
        assert_eq!(format!("{resolver:?}"), "AuthenticatedCallers { .. }");
        let (request, ()) = Request::new(()).into_parts();
        let request = RequestCaller {
            request,
            peer: None,
            callers: resolver,
            pg_pool: None,
            is_billing_enabled: false,
        };
        assert_eq!(format!("{request:?}"), "RequestCaller { .. }");
        Ok(())
    }
}
