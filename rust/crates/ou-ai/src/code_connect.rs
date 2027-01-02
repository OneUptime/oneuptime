//! CODE: CONNECTING REPOSITORIES THAT ARE NOT ON GITHUB (Node's
//! `CodeRepositoryConnectionAPI`).
//!
//! - `POST /code-repository-connection/repositories`: the repositories a token reaches on a
//!   GitLab, Forgejo or Gitea server (or an existing connection), a page at a time.
//! - `POST /code-repository-connection/connect`: connect the ones picked.
//! - `POST /code-repository-connection/connect-git`: connect a Git repository by its HTTPS
//!   address.
//! - `POST /code-repository-connection/list`: the project's connections, to pick one again.
//! - `POST /code-repository-connection/:connectionId/token`: replace a connection's token.
//!
//! Every route acts as a signed-in person, in the project of the request, who may add code
//! repositories to it - what connecting GitHub asks (Node's `GitHubConnectAccess`: a member,
//! a credential that may make changes, the plan code repositories are sold on, and
//! permission to create code repositories) - and not only with some labels: what is connected
//! carries none, and a connection is the whole project's. A route that changes something is
//! refused while the server has Code switched off, before anything else is asked. What each
//! does is [`CodeRepositoryConnector`]'s: it checks the token with the Git server through the
//! guarded transport, and keeps it encrypted. No route ever answers with a token.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{resolve_caller, AuthRefusal, AuthRequestInput, AuthResolver, RefusedBy};
use ou_code_host::connector::CodeRepositoryConnector;
use ou_code_host::hosts::http::{CodeHostTransport, GuardedTransport};
use ou_db_pg::create_scope::create_scope;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::table_permission::CODE_REPOSITORY;
use ou_db_pg::{
    find_table, plan_required_message, DatabaseRequestType, DbError, InteractionProps, PgService,
    PlanType, UserType, PLAN_UNKNOWN_MESSAGE, SUBSCRIPTION_UNPAID_MESSAGE,
};
use ou_wire::{is_valid_request_id, WireErrorResponse, HEADER_REQUEST_ID};
use serde_json::{json, Map, Value};
use uuid::Uuid;

/// What a refused connection says to someone who may not connect one, whatever the reason:
/// not a member, no permission, a team's block, an API key (Node's
/// `GITHUB_CONNECT_PERMISSION_MESSAGE`).
pub const CODE_CONNECT_PERMISSION_MESSAGE: &str =
    "You do not have permission to add code repositories to this project.";

/// What a refused connection says to someone who may add code repositories, but only with some
/// labels. The Dashboard locks its buttons with the same words (`GitHubConnectLock.ts`).
pub const CODE_CONNECT_LABELS_MESSAGE: &str = "Repository connections are shared by the whole project, and your permission covers only code repositories with certain labels. Someone whose permission covers every code repository can add or change connections.";

/// A request made by no one, to a route that needs someone
/// (`DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`).
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";

/// A request for a project's records without a project (`CommonAPI`).
const PROJECT_ID_REQUIRED_MESSAGE: &str = "Project ID is required";

/// What the connection routes use.
#[derive(Clone)]
pub struct CodeConnectionApiState {
    resolver: Arc<dyn AuthResolver>,
    connector: CodeRepositoryConnector,
    products: ServerProducts,
    billing_enabled: bool,
}

impl CodeConnectionApiState {
    /// The routes' state: `resolver` tells callers apart, as for every route; `db` writes the
    /// connections and repositories, as OneUptime itself; Git servers are reached through
    /// `transport` (the egress guard, in production), named by an http address where
    /// `allow_http`; `products` says whether Code is switched on; `billing_enabled` holds
    /// projects to the plan code repositories are sold on.
    pub fn new(
        resolver: Arc<dyn AuthResolver>,
        db: Arc<PgService>,
        transport: Arc<dyn CodeHostTransport>,
        allow_http: bool,
        products: ServerProducts,
        billing_enabled: bool,
    ) -> Self {
        Self {
            resolver,
            connector: CodeRepositoryConnector::new(db, transport, allow_http),
            products,
            billing_enabled,
        }
    }
}

impl CodeConnectionApiState {
    /// The routes' state as the server serves them: Git servers reached through the egress
    /// guard, which keeps out private addresses where `block_private`
    /// (`DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, and always on OneUptime Cloud) and lets a
    /// server be named by an http address only where they are let in
    /// (`CodeHostHttp.isHttpAllowed`).
    pub fn guarded(
        resolver: Arc<dyn AuthResolver>,
        db: Arc<PgService>,
        block_private: bool,
        products: ServerProducts,
        billing_enabled: bool,
    ) -> Self {
        let transport = GuardedTransport::new(block_private);
        let allow_http = transport.is_http_allowed();
        Self::new(
            resolver,
            db,
            Arc::new(transport),
            allow_http,
            products,
            billing_enabled,
        )
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for CodeConnectionApiState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeConnectionApiState")
            .field("connector", &self.connector)
            .field("products", &self.products)
            .field("billing_enabled", &self.billing_enabled)
            .finish_non_exhaustive()
    }
}

/// The connection routes on `state`, to nest under `/api`.
pub fn build_code_connection_router(state: Arc<CodeConnectionApiState>) -> Router {
    Router::new()
        .route(
            "/code-repository-connection/repositories",
            post(repositories),
        )
        .route("/code-repository-connection/connect", post(connect))
        .route("/code-repository-connection/connect-git", post(connect_git))
        .route("/code-repository-connection/list", post(list))
        .route(
            "/code-repository-connection/{connectionId}/token",
            post(replace_token),
        )
        .with_state(state)
}

/// Whether a route only reads, or changes something - refused while Code is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Read,
    Change,
}

/// Who is connecting, once the rule has let them (`GitHubConnectCaller`).
#[derive(Debug)]
struct Caller {
    props: InteractionProps,
    project_id: Uuid,
    user_id: Option<Uuid>,
    body: Map<String, Value>,
}

/// `POST /code-repository-connection/repositories`.
async fn repositories(
    State(state): State<Arc<CodeConnectionApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let caller = match enter(&state, headers, HashMap::new(), &raw, Kind::Read).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal,
    };
    let result = async {
        let source = state.connector.read_source(&caller.body)?;
        let search = caller
            .body
            .get("search")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let page = read_page(caller.body.get("page"));
        state
            .connector
            .list_repositories(caller.project_id, &source, search, page)
            .await
    }
    .await;
    answer(result.map_err(DbError::from), &caller.props)
}

/// `POST /code-repository-connection/connect`.
async fn connect(
    State(state): State<Arc<CodeConnectionApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let caller = match enter(&state, headers, HashMap::new(), &raw, Kind::Change).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal,
    };
    let result = async {
        let source = state.connector.read_source(&caller.body)?;
        let Some(Value::Array(repository_ids)) = caller.body.get("repositoryIds") else {
            return Err(ou_code_host::connector::ConnectorError::BadData(
                "Pick at least one repository to connect.".to_string(),
            ));
        };
        let repository_ids: Vec<String> = repository_ids
            .iter()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect();
        state
            .connector
            .connect(caller.project_id, caller.user_id, &source, &repository_ids)
            .await
    }
    .await;
    answer(result.map_err(DbError::from), &caller.props)
}

/// `POST /code-repository-connection/connect-git`.
async fn connect_git(
    State(state): State<Arc<CodeConnectionApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let caller = match enter(&state, headers, HashMap::new(), &raw, Kind::Change).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal,
    };
    let result = state
        .connector
        .connect_git_repository(caller.project_id, caller.user_id, &caller.body)
        .await;
    answer(result.map_err(DbError::from), &caller.props)
}

/// `POST /code-repository-connection/list`.
async fn list(
    State(state): State<Arc<CodeConnectionApiState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let caller = match enter(&state, headers, HashMap::new(), &raw, Kind::Read).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal,
    };
    let result = state
        .connector
        .list_connections(caller.project_id)
        .await
        .map(|connections| json!({ "connections": connections }));
    answer(result.map_err(DbError::from), &caller.props)
}

/// `POST /code-repository-connection/:connectionId/token`.
async fn replace_token(
    State(state): State<Arc<CodeConnectionApiState>>,
    Path(connection_id): Path<String>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let params = HashMap::from([("connectionId".to_string(), connection_id.clone())]);
    let caller = match enter(&state, headers, params, &raw, Kind::Change).await {
        Ok(caller) => caller,
        Err(refusal) => return refusal,
    };
    let result = state
        .connector
        .replace_token(caller.project_id, &connection_id, &caller.body)
        .await;
    answer(result.map_err(DbError::from), &caller.props)
}

/// Lets a request in as Node's route does: the caller read (`UserMiddleware`), Code on for
/// a route that changes something (`ServerProductRoutes.refuseWhileOff`), then the caller
/// held to what adding code repositories asks (`GitHubConnectAccess.assertMayStart`).
async fn enter(
    state: &CodeConnectionApiState,
    headers: HeaderMap,
    path_params: HashMap<String, String>,
    raw: &Bytes,
    kind: Kind,
) -> Result<Caller, Response> {
    let body = body_of(raw);
    let request_id = request_id_of(&headers);
    let input = AuthRequestInput {
        path_params,
        query_params: HashMap::new(),
        headers,
        body: Some(body.clone()),
    };
    let mut props = resolve_caller(state.resolver.as_ref(), &input)
        .await
        .map_err(|AuthRefusal { error, refused_by }| {
            wire(match refused_by {
                RefusedBy::Middleware => middleware_error_answer(&error, request_id.as_deref()),
                RefusedBy::ErrorHandler => route_error_answer(&error, request_id.as_deref()),
            })
        })?;
    if props.request_id.is_none() {
        props.request_id = request_id;
    }
    if kind == Kind::Change {
        if let Err(error) = state.products.assert_product_is_on(ProductKey::Code).await {
            return Err(next_err(&error, &props));
        }
    }
    match assert_may_start(&props, state.billing_enabled) {
        Ok((project_id, user_id)) => Ok(Caller {
            props,
            project_id,
            user_id,
            body,
        }),
        Err(error) => Err(next_err(&error, &props)),
    }
}

/// Whoever connects repositories to a project must be a signed-in member of it, as a
/// person, with a credential that may make changes, on the plan code repositories are sold
/// on, who may create code repositories (Node's `GitHubConnectAccess.assertMayStart`).
/// Each refusal of who they are says the one sentence; a missing session and the plan say
/// their own.
fn assert_may_start(
    props: &InteractionProps,
    billing_enabled: bool,
) -> Result<(Uuid, Option<Uuid>), DbError> {
    let refused = || DbError::NotAuthorized(CODE_CONNECT_PERMISSION_MESSAGE.to_string());
    if props.is_anonymous() {
        return Err(DbError::NotAuthenticated(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let project = props
        .tenant_id
        .clone()
        .filter(|tenant| !tenant.trim().is_empty())
        .ok_or_else(|| DbError::BadData(PROJECT_ID_REQUIRED_MESSAGE.to_string()))?;
    // A member, as a person: a project API key never connects one.
    let user_id = props
        .user_id
        .as_deref()
        .filter(|user| props.user_type != UserType::Api && !user.trim().is_empty())
        .filter(|_| props.tenant_access(&project).is_some())
        .ok_or_else(refused)?;
    let project_id = Uuid::parse_str(project.trim()).map_err(|_| refused())?;
    // A credential issued for reading only never connects one, whatever its member may do.
    if props.is_read_only_credential && !props.is_root {
        return Err(refused());
    }
    assert_on_plan(props, billing_enabled, PlanType::Growth)?;
    let may_create = props.is_root
        || props.is_master_admin
        || holds_any_of(
            props,
            &project,
            &CODE_REPOSITORY.names(DatabaseRequestType::Create),
        );
    if !may_create {
        return Err(refused());
    }
    if adds_only_with_labels(props) {
        return Err(DbError::NotAuthorized(
            CODE_CONNECT_LABELS_MESSAGE.to_string(),
        ));
    }
    Ok((project_id, Uuid::parse_str(user_id).ok()))
}

/// Whether every permission the caller holds to add a code repository to their project is limited
/// to labels: an ordinary create refuses them one without any of those
/// (`PgService::check_create_scope_of`), which every repository that is connected is.
pub fn adds_only_with_labels(props: &InteractionProps) -> bool {
    if props.is_root || props.is_master_admin {
        return false;
    }
    find_table("CodeRepository")
        .is_none_or(|table| !create_scope(table, props).granted_label_ids.is_empty())
}

/// A feature that needs `required` is refused a project on a lower plan (Node's
/// `BillingPermissions.checkFeatureIsOnPlan`): while billing is on, for anybody held to a
/// plan - a master admin is held to none - a plan that cannot be read, an unpaid
/// subscription and a lower plan each refuse.
fn assert_on_plan(
    props: &InteractionProps,
    billing_enabled: bool,
    required: PlanType,
) -> Result<(), DbError> {
    if !billing_enabled || props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(plan) = props.current_plan else {
        return Err(DbError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
    };
    if props.is_subscription_unpaid {
        return Err(DbError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    if plan.satisfies(required) {
        return Ok(());
    }
    Err(DbError::PaymentRequired(plan_required_message(required)))
}

/// `CallerPermission.holdsAnyOf`: an allow row for one of `permissions`, and no block row
/// without labels on any of them.
fn holds_any_of(props: &InteractionProps, project_id: &str, permissions: &[&str]) -> bool {
    let rows = props
        .tenant_access(project_id)
        .map(|access| access.permissions.as_slice())
        .unwrap_or_default();
    let named = |row: &&ou_db_pg::UserPermission| permissions.contains(&row.permission.as_str());
    let is_blocked = rows
        .iter()
        .filter(named)
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_allowed = rows.iter().filter(named).any(|row| row.is_allow_row());
    is_allowed && !is_blocked
}

/// The page asked for (`typeof body.page === "number" ? body.page : 1`), floored as the
/// connector floors it; what is no number, or none, is the first.
fn read_page(raw: Option<&Value>) -> i64 {
    let Some(number) = raw.and_then(Value::as_f64).filter(|n| n.is_finite()) else {
        return 1;
    };
    let floored = number.floor();
    if floored < 1.0 {
        1
    } else if floored > 100.0 {
        100
    } else {
        // Between 1 and 100: exact.
        floored as i64
    }
}

/// An answer Node's error shapes give.
fn wire(answer: WireErrorResponse) -> Response {
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(Value::Object(answer.body))).into_response()
}

/// The express error handler's answer (`next(err)`): the reason in `error`.
fn next_err(error: &DbError, props: &InteractionProps) -> Response {
    if let DbError::Database(detail) = error {
        tracing::error!(error = %detail, "a Code connection route failed");
    }
    wire(route_error_answer(error, props.request_id.as_deref()))
}

/// The request's id, as the error answers quote it.
fn request_id_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(HEADER_REQUEST_ID)
        .and_then(|value| value.to_str().ok())
        .filter(|id| is_valid_request_id(id))
        .map(str::to_string)
}

/// The JSON object a request carries, or an empty one.
fn body_of(raw: &Bytes) -> Map<String, Value> {
    match serde_json::from_slice(raw) {
        Ok(Value::Object(body)) => body,
        _ => Map::new(),
    }
}

/// A route's answer: its JSON, or the error handler's answer to what it threw.
fn answer(result: Result<Value, DbError>, props: &InteractionProps) -> Response {
    match result {
        Ok(json) => (StatusCode::OK, Json(json)).into_response(),
        Err(error) => next_err(&error, props),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_is_a_whole_number_from_one_to_a_hundred() {
        assert_eq!(read_page(None), 1);
        assert_eq!(read_page(Some(&json!("3"))), 1);
        assert_eq!(read_page(Some(&json!(2.7))), 2);
        assert_eq!(read_page(Some(&json!(-4))), 1);
        assert_eq!(read_page(Some(&json!(500))), 100);
    }
}

#[cfg(test)]
#[path = "code_connect_tests.rs"]
mod coverage_tests;
