//! Who is calling an analytics route, derived as Node derives it.
//!
//! Node gives each analytics route its caller through
//! `UserMiddleware.getUserMiddleware`: the session, project or master API key,
//! or MCP delegation behind the request, the project it names
//! (`ProjectMiddleware.getProjectId`), and what that caller may do there, read
//! from the stores. A caller is never what the request's headers claim it is.
//!
//! Every route takes a [`RequestCaller`]: the request's headers, and the
//! caller the state's [`CallerResolver`] found behind them. ou-analytics-api
//! ships [`AuthenticatedCallers`], which resolves through ou-base-api's
//! [`authenticate_request`].

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{FromRequestParts, Query};
use axum::http::request::Parts;
use axum::http::HeaderValue;
use ou_base_api::{authenticate_request, AuthRequestInput, AuthResolver};
use ou_db_pg::{
    DbError, InteractionProps, PermissionScope, UserPermission, UserTenantAccessPermission,
};
use ou_wire::HEADER_API_KEY;

use crate::scope::{extract_api_key_from_headers, CallerContext};
use crate::{AnalyticsApiError, AnalyticsApiState};

/// Finds who is calling: the port of `UserMiddleware.getUserMiddleware`.
#[async_trait]
pub trait CallerResolver: Send + Sync {
    /// The caller behind the credentials `request` carries.
    async fn resolve_caller(&self, request: &Parts) -> Result<CallerContext, AnalyticsApiError>;
}

/// Resolves callers through ou-base-api's [`authenticate_request`].
///
/// What the resolver cannot tell yet is read so that it grants nothing: a
/// grant limited to labels or to what the caller owns reaches no record (the
/// records it reaches are Postgres's to name), a block row blocks its
/// permission outright, a request across projects holds a permission only
/// where every project it reads grants it, and the company AI tool services a
/// caller may not read are unknown, so such a caller reads no span.
#[derive(Clone)]
pub struct AuthenticatedCallers {
    resolver: Arc<dyn AuthResolver>,
}

impl AuthenticatedCallers {
    /// Tells callers apart with `resolver`.
    pub fn new(resolver: Arc<dyn AuthResolver>) -> Self {
        Self { resolver }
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
    async fn resolve_caller(&self, request: &Parts) -> Result<CallerContext, AnalyticsApiError> {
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
            body: None,
        };
        let props = authenticate_request(self.resolver.as_ref(), &input)
            .await
            .map_err(refused_by_auth)?;
        Ok(caller_of(&props))
    }
}

/// `UserMiddleware`'s refusal, in its own status and words; a store that
/// failed is the server's fault, and its words stay in the log.
fn refused_by_auth(err: DbError) -> AnalyticsApiError {
    match err {
        DbError::Database(message) => AnalyticsApiError::Internal(message),
        other => AnalyticsApiError::Refused(other.exception_code(), other.to_string()),
    }
}

/// The caller `props` describe, in the terms the analytics checks read.
fn caller_of(props: &InteractionProps) -> CallerContext {
    let mut caller = CallerContext {
        tenant_id: props.normalized_tenant_id(),
        api_key: props.api_key_id.clone(),
        is_multi_tenant_query: props.is_multi_tenant_request,
        user_id: props.user_id.clone(),
        is_root: props.is_root,
        is_master_admin: props.is_master_admin,
        can_write: !props.is_read_only_credential,
        llm_restricted_services_unknown: true,
        ..CallerContext::default()
    };
    if props.is_multi_tenant_request {
        let mut projects: Vec<(&String, &UserTenantAccessPermission)> = props
            .user_tenant_access_permission
            .iter()
            .filter(|(_, access)| !access.is_sso_sign_in_awaited)
            .collect();
        projects.sort_by(|a, b| a.0.cmp(b.0));
        let mut held: Option<BTreeSet<String>> = None;
        for (project_id, access) in projects {
            caller.allowed_project_ids.push(project_id.clone());
            let (granted, blocked) = grants_of(&access.permissions);
            caller.blocked_permissions.extend(blocked);
            held = Some(match held {
                None => granted,
                Some(so_far) => so_far.intersection(&granted).cloned().collect(),
            });
        }
        caller.permissions = held.unwrap_or_default();
    } else if let Some(access) = caller
        .tenant_id
        .as_deref()
        .and_then(|tenant| props.tenant_access(tenant))
    {
        let (granted, blocked) = grants_of(&access.permissions);
        caller.permissions = granted;
        caller.blocked_permissions = blocked;
    }
    caller
}

/// The permissions `rows` grant on every record of their project, and the
/// permissions they block anywhere.
fn grants_of(rows: &[UserPermission]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut granted = BTreeSet::new();
    let mut blocked = BTreeSet::new();
    for row in rows {
        if row.is_block_permission {
            blocked.insert(row.permission.clone());
        } else if reaches_every_record(row) {
            granted.insert(row.permission.clone());
        }
    }
    (granted, blocked)
}

/// Whether a grant is limited by neither labels nor ownership.
fn reaches_every_record(row: &UserPermission) -> bool {
    row.label_ids.is_empty() && matches!(row.scope, None | Some(PermissionScope::All))
}

/// Who sent a route's request: [`RequestCaller::caller`] gives the caller, or
/// the refusal resolving it met, where the route asks.
pub struct RequestCaller {
    caller: Result<CallerContext, AnalyticsApiError>,
}

impl RequestCaller {
    /// Who sent the request, or why that could not be told.
    pub fn caller(&self) -> Result<CallerContext, AnalyticsApiError> {
        self.caller.clone()
    }
}

/// A caller holds what its credentials may reach: nothing of it is printed.
impl fmt::Debug for RequestCaller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestCaller").finish_non_exhaustive()
    }
}

impl FromRequestParts<Arc<AnalyticsApiState>> for RequestCaller {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<AnalyticsApiState>,
    ) -> Result<Self, Self::Rejection> {
        Ok(Self {
            caller: state.callers.resolve_caller(parts).await,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn only_grants_that_reach_every_record_are_held() {
        let labelled = UserPermission {
            label_ids: vec!["l-1".to_string()],
            ..grant("ReadTelemetryServiceLog")
        };
        let owned = UserPermission {
            scope: Some(PermissionScope::Owned),
            ..grant("ReadTelemetryServiceTraces")
        };
        let by_labels = UserPermission {
            scope: Some(PermissionScope::Labels),
            ..grant("ReadTelemetryServiceMetrics")
        };
        let everywhere = UserPermission {
            scope: Some(PermissionScope::All),
            ..grant("ProjectMember")
        };
        let block = UserPermission {
            is_block_permission: true,
            label_ids: vec!["l-2".to_string()],
            ..grant("ReadTelemetryServiceLog")
        };
        let (granted, blocked) = grants_of(&[
            labelled,
            owned,
            by_labels,
            everywhere,
            block,
            grant("ReadLog"),
        ]);
        assert_eq!(
            granted.into_iter().collect::<Vec<_>>(),
            vec!["ProjectMember".to_string(), "ReadLog".to_string()]
        );
        assert_eq!(
            blocked.into_iter().collect::<Vec<_>>(),
            vec!["ReadTelemetryServiceLog".to_string()]
        );
    }

    #[test]
    fn across_projects_a_permission_is_held_only_where_every_project_grants_it() {
        let mut props = InteractionProps::for_user("u-1", None::<String>);
        props.is_multi_tenant_request = true;
        props.user_tenant_access_permission.insert(
            "p-2".to_string(),
            access(vec![grant("ReadLog"), grant("ProjectMember")], false),
        );
        props
            .user_tenant_access_permission
            .insert("p-1".to_string(), access(vec![grant("ReadLog")], false));
        props
            .user_tenant_access_permission
            .insert("p-3".to_string(), access(vec![grant("ProjectOwner")], true));
        let caller = caller_of(&props);
        assert_eq!(caller.allowed_project_ids, vec!["p-1", "p-2"]);
        assert_eq!(
            caller.permissions.into_iter().collect::<Vec<_>>(),
            vec!["ReadLog".to_string()]
        );
        assert!(caller.llm_restricted_services_unknown);

        props.user_tenant_access_permission.clear();
        assert!(caller_of(&props).permissions.is_empty());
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
            access(vec![grant("ReadLog"), block], false),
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
        assert!(caller.allowed_project_ids.is_empty());

        // A project the caller holds nothing in grants nothing.
        let stranger = caller_of(&InteractionProps::for_user("u-2", Some("P-9")));
        assert_eq!(stranger.tenant_id.as_deref(), Some("p-9"));
        assert!(stranger.permissions.is_empty());
        assert!(stranger.blocked_permissions.is_empty());
    }

    #[test]
    fn a_store_that_failed_is_not_explained_to_the_caller() {
        assert!(matches!(
            refused_by_auth(DbError::Database("connection refused".to_string())),
            AnalyticsApiError::Internal(_)
        ));
        assert!(matches!(
            refused_by_auth(DbError::NotAuthenticated("no".to_string())),
            AnalyticsApiError::Refused(ou_wire::ExceptionCode::NotAuthenticatedException, _)
        ));
    }

    #[test]
    fn nothing_of_a_resolver_or_a_request_is_printed() -> Result<(), Box<dyn std::error::Error>> {
        let resolver = AuthenticatedCallers::new(Arc::new(ou_base_api::InMemoryAuthResolver::new(
            concat!("jwt", "-", "secret"),
        )));
        assert_eq!(format!("{resolver:?}"), "AuthenticatedCallers { .. }");
        let request = RequestCaller {
            caller: Ok(CallerContext::default()),
        };
        assert_eq!(format!("{request:?}"), "RequestCaller { .. }");
        Ok(())
    }
}
