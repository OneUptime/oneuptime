//! `UserAuthorization`, `ProjectAuthorization`, and `McpDelegation` authentication &
//! tenant-resolution middleware matching OneUptime's exact precedence rules:
//!
//! 1. `x-oneuptime-mcp-delegation` (exclusive; rejects if `apikey` also present)
//! 2. `ProjectMiddleware` tenant extraction (`params.projectId` -> `params.tenantid` ->
//!    `query.tenantid` -> `headers.tenantid` -> `headers.projectid` -> `body.projectId`)
//!    + mutual exclusion with `is-multi-tenant-query` (`400`)
//! 3. `apikey` header (Project API Key or Master API Key -> `400 "Invalid API Key"` on bad key;
//!    never falls through to anonymous)
//! 4. User JWT (`user-token` cookie -> `Authorization: Bearer` -> anonymous `Public`),
//!    project existence (`405`), blocked project (`403`), and SSO checks (`406`)
//!
//! Then `CommonAPI.getDatabaseCommonInteractionProps`: a request a middleware put in a project
//! (a project API key's own) that still asks across projects with `is-multi-tenant-query` is
//! refused (`400`), and the plan the request is held to is read. Only its people, and its API
//! keys, are held to a project's plan: whoever is outside it learns nothing of what it pays.
//!
//! Node answers a refusal in one of two ways ([`RefusedBy`]): `UserMiddleware` and
//! `McpDelegationAuthorization` answer their own (`Response.sendErrorResponse`, `message`);
//! `ProjectMiddleware`'s API key check, `CommonAPI` and the route hand theirs to the express
//! error handler (`next(err)`, `error`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::stream::{self, StreamExt, TryStreamExt};
use http::{HeaderMap, HeaderValue};
#[cfg(any(test, feature = "testkit"))]
use ou_crypto::{timing_safe_equal, verify_hs256_jwt};
pub use ou_db_pg::ProjectPlan;
use ou_db_pg::{
    invalid_id_in_query, validate_uuid, AccessChange, DatabaseRequestType, DbError,
    InteractionProps, PlanType, RbacEngine, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission, SSO_REQUIRED_MESSAGE,
};
use ou_schema_ir::PgTableDescriptor;
use ou_wire::{
    is_valid_request_id, HEADER_API_KEY, HEADER_MULTI_TENANT, HEADER_REQUEST_ID, HEADER_TENANT_ID,
};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Header name carrying an MCP server delegation token (`McpDelegationToken.HEADER_NAME`).
pub const HEADER_MCP_DELEGATION: &str = "x-oneuptime-mcp-delegation";
/// Secondary tenant header accepted by `ProjectMiddleware.getProjectId`.
pub const HEADER_PROJECT_ID: &str = "projectid";
/// Cookie name carrying the signed-in dashboard user's JWT.
pub const COOKIE_USER_TOKEN: &str = "user-token";
/// Audit label recorded for instance-wide Master API Key calls.
pub const MASTER_API_KEY_AUDIT_NAME: &str = "Master API Key";

/// `ExceptionMessages.UserBlocked`.
const USER_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";
/// `ExceptionMessages.ProjectBlocked`: the dashboard tells a blocked project's `403` from any
/// other by this message, and shows the project's notice instead of the Forbidden page.
const PROJECT_BLOCKED_MESSAGE: &str =
    "This project has been blocked. Please contact your administrator.";
/// `TenantNotFoundException` as `UserMiddleware` raises it for a project that does not exist.
const TENANT_NOT_FOUND_MESSAGE: &str = "Invalid tenantId";
/// `MultiTenantQuery.WITH_PROJECT_MESSAGE`.
const WITH_PROJECT_MESSAGE: &str = "A request is made in one project, or across all of your projects with the 'is-multi-tenant-query' header - not both. Please leave out the header to work in the project this request names, or the project ID to read across your projects.";
/// The global permissions every project API key holds
/// (`APIKeyAccessPermission.getDefaultApiGlobalPermission`).
const API_KEY_GLOBAL_PERMISSIONS: [&str; 4] =
    ["Public", "User", "CurrentUser", "AuthenticatedRequest"];
/// What `UserMiddleware` answers for every access token it cannot use, whatever the reason.
const INVALID_ACCESS_TOKEN_MESSAGE: &str =
    "AccessToken is invalid or expired. Please refresh your token.";

/// Extracted HTTP request metadata fed into `authenticate_request`.
#[derive(Debug, Clone, Default)]
pub struct AuthRequestInput {
    /// Route path params (e.g. `projectId`, `tenantid`).
    pub path_params: HashMap<String, String>,
    /// URL query string parameters (e.g. `tenantid`).
    pub query_params: HashMap<String, String>,
    /// HTTP headers.
    pub headers: HeaderMap,
    /// Parsed JSON body object, if any.
    pub body: Option<Map<String, Value>>,
}

/// Verified MCP OAuth delegation token claims.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpDelegationClaims {
    /// Grant UUID.
    pub grant_id: String,
    /// OAuth client ID.
    pub client_id: String,
    /// Human-readable OAuth client name.
    pub client_name: String,
    /// Acting user UUID.
    pub user_id: String,
    /// Pinned project UUID.
    pub project_id: String,
    /// Whether the OAuth grant permits write operations (`false` -> `is_read_only_credential = true`).
    pub can_write: bool,
}

/// Resolved API key credential returned by `AuthResolver::resolve_api_key`.
#[derive(Debug, Clone)]
pub enum ResolvedApiKey {
    /// Instance-wide Master API Key.
    Master {
        /// Optional master admin user ID associated with the instance.
        master_admin_user_id: Option<String>,
    },
    /// Project-scoped API Key.
    Project {
        /// Project UUID the key belongs to.
        project_id: String,
        /// API key row UUID.
        api_key_id: String,
        /// API key display name.
        api_key_name: String,
        /// Permissions granted to this key in `project_id`.
        permissions: UserTenantAccessPermission,
        /// Whether the key is read-only.
        is_read_only: bool,
    },
}

/// Verified user JWT session claims returned by `AuthResolver::resolve_user_session`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserSessionClaims {
    /// User UUID.
    pub user_id: String,
    /// Optional session UUID.
    #[serde(default)]
    pub session_id: Option<String>,
    /// Whether this user is currently a master administrator.
    #[serde(default)]
    pub is_master_admin: bool,
    /// Optional Unix expiration timestamp in seconds.
    #[serde(default)]
    pub exp: Option<i64>,
}

/// Standing of a project / tenant for request authorization.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAuthState {
    /// Project UUID.
    pub project_id: String,
    /// Whether the project has been blocked by instance admins (`403 Forbidden`).
    pub is_blocked: bool,
    /// Active subscription plan tier; `None` where billing is off, or where the plan cannot be
    /// told, which [`AuthResolver::get_current_plan`] refuses whoever is held to it for.
    pub current_plan: Option<PlanType>,
    /// Whether the project's subscription is unpaid (`402`).
    pub is_subscription_unpaid: bool,
    /// Whether the project requires SSO sign-in (`406` unless satisfied).
    pub requires_sso: bool,
}

/// Outcome of checking SSO satisfaction for `(user_id, project_id)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SsoCheckStatus {
    /// Project does not require SSO or request already satisfied it.
    Satisfied,
    /// Project requires SSO sign-in not yet satisfied by this request (`406`).
    Awaited,
}

/// The SSO sign-in that let a person into a project, copied for what acts for them there later
/// without a browser: a connected MCP client (`McpOAuthGrantSsoEvidence`). Each later use is held
/// to the copy as a browser's request is to the sign-in itself, so it never outlives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoEvidence {
    /// The kind of provider that gave the sign-in (`SsoProviderType`).
    pub provider_type: String,
    /// The provider, when the sign-in names one.
    pub provider_id: Option<String>,
    /// When the sign-in lapses.
    pub expires_at: DateTime<Utc>,
    /// When it was copied: it was given before then.
    pub captured_at: Option<DateTime<Utc>>,
}

/// What a request shows of the SSO sign-in a project asks a person for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SsoShown {
    /// The project asks them for none.
    NotAsked,
    /// The sign-in that lets them in.
    Shown(SsoEvidence),
    /// None that does.
    Awaited,
}

/// Pluggable asynchronous authentication, session, project, SSO, and permission resolver.
#[async_trait]
pub trait AuthResolver: Send + Sync {
    /// Whether MCP OAuth delegation is enabled on this server.
    async fn is_mcp_oauth_enabled(&self) -> bool;
    /// Whether the instance runs Enterprise Edition.
    async fn is_enterprise_edition(&self) -> bool {
        true
    }
    /// Verifies an `x-oneuptime-mcp-delegation` header token.
    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError>;
    /// Resolves a validated UUID `apikey` header into a Master or Project API key.
    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError>;
    /// Verifies a user JWT (`user-token` cookie or `Authorization: Bearer`) and checks live session.
    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError>;
    /// Returns `true` if `user_id` is blocked (`401`).
    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError>;
    /// Fetches project existence, blocked state, billing plan, and SSO requirement (`None` -> `405`).
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError>;
    /// `CallerPlan.withPlan`, which `CommonAPI` asks of every request held to its project's plan
    /// (by someone with access in the project, who is no server admin): the plan of `project_id`, as
    /// `ProjectService.getCurrentPlan` reads it, which the request is held to; or what Node
    /// answers every such request with when it cannot be told: the project is gone, has no plan
    /// yet, or is on a plan this server does not define. `None` where billing holds no one to a
    /// plan: the request keeps what [`Self::get_project`] gave.
    async fn get_current_plan(&self, _project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        Ok(None)
    }
    /// `ProjectService.forgetCurrentPlan`: `project_id`'s plan was just changed on this server,
    /// so what this server keeps of the project's plan is read again on its next request, and
    /// the new plan applies at once here. Other servers keep theirs until it runs out, within
    /// the minute. Nothing for a resolver that keeps no plan.
    async fn forget_current_plan(&self, _project_id: &str) {}
    /// Forgets what this server keeps that `change` makes stale: called by another part of the
    /// server that heard of the change too, before it asks again who may do what. Nothing for a
    /// resolver that keeps nothing.
    fn access_changed(&self, _change: &AccessChange) {}
    /// A person just made a request (`UserService.updateLastActive`): what the lists of users
    /// show as when they were last active. It returns at once, and nothing fails with it.
    /// Nothing for a resolver that keeps no such date.
    fn person_is_active(&self, _user_id: &str) {}
    /// Likewise for the project somebody, or an API key, works in
    /// (`ProjectService.updateLastActive`).
    fn project_is_active(&self, _project_id: &str) {}
    /// Checks whether the request satisfies `project_id`'s SSO requirement.
    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError>;
    /// What the request shows of the SSO sign-in `project_id` asks `user_id` for, to keep with
    /// what they approve there (`McpOAuthSso.getRequirement`, then `captureEvidence`). A resolver
    /// that cannot copy a sign-in says none was shown.
    async fn sso_shown(
        &self,
        _user_id: &str,
        project_id: &str,
        _headers: &HeaderMap,
    ) -> Result<SsoShown, DbError> {
        Ok(match self.get_project(project_id).await? {
            Some(project) if !project.requires_sso => SsoShown::NotAsked,
            _ => SsoShown::Awaited,
        })
    }
    /// Whether `evidence` lets `user_id` into `project_id` now (`McpOAuthSso.getRequirement`,
    /// then `isEvidenceSatisfied`): nothing needs to where no SSO is asked for, and where it is,
    /// a sign-in nobody copied never does.
    async fn is_sso_satisfied_by(
        &self,
        _user_id: &str,
        project_id: &str,
        _evidence: Option<&SsoEvidence>,
    ) -> Result<bool, DbError> {
        let project = self.get_project(project_id).await?;
        Ok(project.is_some_and(|project| !project.requires_sso))
    }
    /// Loads a user's global permissions and accessible project IDs.
    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError>;
    /// Loads a user's tenant permissions in `project_id` (`None` if not a member).
    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError>;
    /// Loads the accepted team UUIDs `user_id` belongs to in `project_id`.
    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError>;
}

/// Extracts `tenant_id` using exact `ProjectMiddleware.getProjectId` precedence:
/// 1. `params.projectId`
/// 2. `params.tenantid`
/// 3. `query.tenantid`
/// 4. `headers.tenantid`
/// 5. `headers.projectid`
/// 6. `body.projectId`
pub fn extract_project_id_raw(input: &AuthRequestInput) -> Option<String> {
    if let Some(v) = input
        .path_params
        .get("projectId")
        .filter(|s| !s.trim().is_empty())
    {
        return Some(v.trim().to_string());
    }
    if let Some(v) = input
        .path_params
        .get("tenantid")
        .filter(|s| !s.trim().is_empty())
    {
        return Some(v.trim().to_string());
    }
    if let Some(v) = input
        .query_params
        .get("tenantid")
        .filter(|s| !s.trim().is_empty())
    {
        return Some(v.trim().to_string());
    }
    if let Some(v) = node_header(&input.headers, HEADER_TENANT_ID).filter(|s| !s.is_empty()) {
        return Some(v);
    }
    if let Some(v) = node_header(&input.headers, HEADER_PROJECT_ID).filter(|s| !s.is_empty()) {
        return Some(v);
    }
    if let Some(v) = input
        .body
        .as_ref()
        .and_then(|b| b.get("projectId"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        return Some(v.trim().to_string());
    }
    None
}

/// The value of cookie `cookie_name` as Node's `cookie-parser` (`cookie` 0.7) reads it: the
/// `Cookie` headers joined with `"; "`, the first pair of that name kept (an empty one too), the
/// spaces and tabs around its value dropped, then one pair of double quotes around it, and its
/// `%`-escapes decoded when they decode (`decodeURIComponent`; the raw value when they do not).
pub fn extract_cookie_value(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    request_cookies(headers)
        .into_iter()
        .find(|(name, _)| name == cookie_name)
        .map(|(_, value)| value)
}

/// Every cookie of the request, in order, as Express's `cookie-parser` reads them: of two
/// cookies of one name, the first is the one kept.
pub(crate) fn request_cookies(headers: &HeaderMap) -> Vec<(String, String)> {
    let lines: Vec<String> = headers
        .get_all(http::header::COOKIE)
        .iter()
        .map(node_value)
        .collect();
    let joined = lines.join("; ");
    let mut cookies: Vec<(String, String)> = Vec::new();
    let mut names: HashSet<&str> = HashSet::new();
    for pair in joined.split(';') {
        // A pair without `=` is no cookie at all.
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim_matches([' ', '\t']);
        if !names.insert(name) {
            continue;
        }
        let mut value = value.trim_matches([' ', '\t']);
        if value.starts_with('"') && value.ends_with('"') {
            // A lone `"` is both quotes, and leaves nothing.
            value = value.get(1..value.len() - 1).unwrap_or_default();
        }
        let value = decode_uri_component(value).unwrap_or_else(|| value.to_string());
        cookies.push((name.to_string(), value));
    }
    cookies
}

/// JavaScript's `decodeURIComponent`: `None` where it throws (a `%` not followed by two hex
/// digits, or escapes that are not UTF-8).
fn decode_uri_component(text: &str) -> Option<String> {
    let mut decoded = String::with_capacity(text.len());
    let mut escaped: Vec<u8> = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let high = chars.next().and_then(|h| h.to_digit(16))?;
            let low = chars.next().and_then(|l| l.to_digit(16))?;
            escaped.push(u8::try_from(high * 16 + low).ok()?);
            continue;
        }
        decoded.push_str(std::str::from_utf8(&escaped).ok()?);
        escaped.clear();
        decoded.push(c);
    }
    decoded.push_str(std::str::from_utf8(&escaped).ok()?);
    Some(decoded)
}

/// Extracts a user access token (`user-token` cookie first, then `Authorization: Bearer <token>`).
pub fn extract_user_access_token(headers: &HeaderMap) -> Option<String> {
    // An empty cookie is no token: Node goes on to the `Authorization` header.
    if let Some(cookie) = extract_cookie_value(headers, COOKIE_USER_TOKEN).filter(|c| !c.is_empty())
    {
        return Some(cookie);
    }
    // Node keeps the first of repeated `Authorization` headers and drops the rest, and takes the
    // token as everything after `"Bearer "`, spaces too. (The spaces and tabs at the end of a
    // header are gone already, so `"Bearer "` alone is no token.)
    let auth = headers.get(http::header::AUTHORIZATION).map(node_value)?;
    auth.strip_prefix("Bearer ").map(ToString::to_string)
}

/// One header line's value as Node reads it: its bytes as Latin-1, without the spaces and tabs
/// around it.
fn node_value(value: &HeaderValue) -> String {
    let text: String = value.as_bytes().iter().copied().map(char::from).collect();
    text.trim_matches([' ', '\t']).to_string()
}

/// `req.headers[name]` as Node reads it: the lines of a repeated header joined with `", "`. Two
/// API keys, tenant IDs, request IDs or MCP tokens so make one value that is none of them.
pub(crate) fn node_header(headers: &HeaderMap, name: &str) -> Option<String> {
    let lines: Vec<String> = headers.get_all(name).iter().map(node_value).collect();
    (!lines.is_empty()).then(|| lines.join(", "))
}

/// Whether the request asks across the caller's projects. Node reads the header as
/// `Boolean(req.headers["is-multi-tenant-query"])`: any value but an empty one, `"false"` too.
fn is_multi_tenant_header(headers: &HeaderMap) -> bool {
    node_header(headers, HEADER_MULTI_TENANT).is_some_and(|v| !v.is_empty())
}

/// Whether the request still asks across the caller's projects once the middleware is done with
/// it, as `CommonAPI` reads it (`MultiTenantQuery.isRequested`). `McpDelegationAuthorization`
/// drops the header from the request it takes: an MCP client's request is for one project.
fn asks_across_projects(headers: &HeaderMap) -> bool {
    is_multi_tenant_header(headers) && node_header(headers, HEADER_MCP_DELEGATION).is_none()
}

/// The request's ID, when the `X-Request-Id` it came with is one OneUptime keeps (`RequestId`).
pub(crate) fn extract_request_id(headers: &HeaderMap) -> Option<String> {
    node_header(headers, HEADER_REQUEST_ID).filter(|id| is_valid_request_id(id))
}

fn user_blocked() -> DbError {
    DbError::NotAuthenticated(USER_BLOCKED_MESSAGE.to_string())
}

fn project_blocked() -> DbError {
    DbError::Forbidden(PROJECT_BLOCKED_MESSAGE.to_string())
}

fn tenant_not_found() -> DbError {
    DbError::TenantNotFound(TENANT_NOT_FOUND_MESSAGE.to_string())
}

/// Node answers every access token it cannot use alike (`401`, one message), whatever the
/// resolver found wrong with it; a lookup that failed is still answered as itself.
fn invalid_access_token(err: DbError) -> DbError {
    match err {
        DbError::NotAuthenticated(_) => {
            DbError::NotAuthenticated(INVALID_ACCESS_TOKEN_MESSAGE.to_string())
        }
        other => other,
    }
}

/// Who answers a request Node refuses, which decides the field its answer says why in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusedBy {
    /// `UserMiddleware` and `McpDelegationAuthorization`, which answer their own refusals
    /// (`Response.sendErrorResponse`): the reason in `message`.
    Middleware,
    /// The express error handler, which every route's `next(err)` reaches, and
    /// `ProjectMiddleware`'s API key check, `CommonAPI` and a route's own checks with it
    /// (`StartServer.expressErrorHandler`): the reason in `error`.
    ErrorHandler,
}

/// A request [`resolve_caller`] refused: why, and who answers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRefusal {
    /// Why.
    pub error: DbError,
    /// Who answers it.
    pub refused_by: RefusedBy,
}

impl AuthRefusal {
    /// `error`, answered by `UserMiddleware` or `McpDelegationAuthorization`.
    pub fn by_middleware(error: DbError) -> Self {
        Self {
            error,
            refused_by: RefusedBy::Middleware,
        }
    }

    /// `error`, answered by the express error handler.
    pub fn by_error_handler(error: DbError) -> Self {
        Self {
            error,
            refused_by: RefusedBy::ErrorHandler,
        }
    }
}

/// Node's `UserPermission.getSsoSignInAwaitedTenantAccessPermission`: the set of a project whose
/// SSO requirement the session has not met, in a request across projects. The project stays in
/// the person's project list, so they can be sent to sign in with its SSO, and answers nothing
/// else: the set holds the SSO marker alone (`UnAuthorizedSsoUser`) - not what every signed-in
/// user holds, not Project User - so the project answers what the lists naming that marker read.
pub fn sso_sign_in_awaited_access() -> UserTenantAccessPermission {
    UserTenantAccessPermission {
        permissions: vec![UserPermission {
            permission: "UnAuthorizedSsoUser".to_string(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: None,
            team_id: None,
            team_name: None,
        }],
        is_sso_sign_in_awaited: true,
    }
}

/// Full authentication & tenant-resolution pipeline executing exact OneUptime middleware precedence.
pub async fn authenticate_request(
    resolver: &dyn AuthResolver,
    input: &AuthRequestInput,
) -> Result<InteractionProps, DbError> {
    resolve_caller(resolver, input)
        .await
        .map_err(|refusal| refusal.error)
}

/// [`authenticate_request`], with who answers a refusal as Node answers it: the middleware
/// (`UserMiddleware.getUserMiddleware`), then `CommonAPI.getDatabaseCommonInteractionProps`,
/// which refuses a request in a project that still asks across projects, and reads the project
/// of a request made by no one and the plan the request is held to.
pub async fn resolve_caller(
    resolver: &dyn AuthResolver,
    input: &AuthRequestInput,
) -> Result<InteractionProps, AuthRefusal> {
    let mut props = identify(resolver, input, Through::CommonApi).await?;
    // In one project, or across the caller's projects: never both (`MultiTenantQuery`). The
    // middleware refused a project the request names; `CommonAPI` refuses one a middleware gave
    // it (a project API key's own), before anything is read for it.
    if props.tenant_id.is_some() && asks_across_projects(&input.headers) {
        return Err(AuthRefusal::by_error_handler(DbError::BadData(
            WITH_PROJECT_MESSAGE.to_string(),
        )));
    }
    // The plan the request is held to (`CommonAPI.getDatabaseCommonInteractionProps`): its
    // project's, for everyone with access in it but OneUptime itself and a server admin, whom no
    // plan holds. One that cannot be told refuses the request; it never reads as every plan.
    // Whoever has no access in the project is answered by its permissions, and not told its plan.
    if !props.is_root && !props.is_master_admin {
        let held_in = props.tenant_id.clone();
        if let Some(project_id) = held_in.filter(|id| props.tenant_access(id).is_some()) {
            if let Some(plan) = resolver
                .get_current_plan(&project_id)
                .await
                .map_err(AuthRefusal::by_error_handler)?
            {
                props.current_plan = Some(plan.plan);
                props.is_subscription_unpaid = plan.is_subscription_unpaid;
            }
        }
    }
    Ok(props)
}

/// Who the request is as `UserMiddleware.getUserMiddleware` alone tells it, for a route that
/// never asks `CommonAPI` for its caller (the MCP consent screen's calls): a request made by no
/// one passes as Public, its project unread, and no plan holds anyone. A refusal says who
/// answers it.
pub async fn resolve_user_middleware(
    resolver: &dyn AuthResolver,
    input: &AuthRequestInput,
) -> Result<InteractionProps, AuthRefusal> {
    identify(resolver, input, Through::Middleware).await
}

/// How far a request goes before its route: the middleware alone, or `CommonAPI` after it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Through {
    Middleware,
    CommonApi,
}

/// Who the request is, with its id and the server's edition beside it.
async fn identify(
    resolver: &dyn AuthResolver,
    input: &AuthRequestInput,
    through: Through,
) -> Result<InteractionProps, AuthRefusal> {
    let request_id = extract_request_id(&input.headers);
    let is_enterprise = resolver.is_enterprise_edition().await;
    let mut props = authenticate(resolver, input, through).await?;
    props.is_enterprise_edition = is_enterprise;
    props.request_id = request_id;
    Ok(props)
}

/// Who the request is, by the first credential it carries (see the module's precedence list).
async fn authenticate(
    resolver: &dyn AuthResolver,
    input: &AuthRequestInput,
    through: Through,
) -> Result<InteractionProps, AuthRefusal> {
    // Precedence 1: `x-oneuptime-mcp-delegation` (exclusive; claims request on presence)
    if let Some(token) = node_header(&input.headers, HEADER_MCP_DELEGATION) {
        return authenticate_mcp_delegation(resolver, &input.headers, &token)
            .await
            .map_err(AuthRefusal::by_middleware);
    }

    // Precedence 2: `ProjectMiddleware` tenant extraction + mutual exclusion
    let raw_tenant = extract_project_id_raw(input);
    let multi_tenant = is_multi_tenant_header(&input.headers);
    if raw_tenant.is_some() && multi_tenant {
        return Err(AuthRefusal::by_middleware(DbError::BadData(
            WITH_PROJECT_MESSAGE.to_string(),
        )));
    }
    // Node looks for the caller's teams in the project, which its query refuses for no ID.
    let validated_tenant = raw_tenant
        .map(|raw| match validate_uuid(&raw) {
            Ok(tenant) => Ok(tenant.to_string()),
            Err(_) => {
                let sent = json!({ "_type": "ObjectID", "value": raw });
                Err(invalid_id_in_query("projectId", &sent))
            }
        })
        .transpose();

    // Precedence 3: `apikey` header (presence claims request -> never falls through!). The key
    // check hands every refusal to the express error handler (`next(err)`). A project API key
    // names its own project, so a malformed `tenantid`/`projectid` header is checked only for the
    // master API key.
    if let Some(raw_key) = node_header(&input.headers, HEADER_API_KEY) {
        return authenticate_api_key(resolver, &raw_key, validated_tenant, multi_tenant)
            .await
            .map_err(AuthRefusal::by_error_handler);
    }

    // Precedence 4: User JWT (`user-token` cookie -> `Authorization: Bearer` -> anonymous
    // `Public`). The middleware answers what it refuses a session for; a request without one
    // it lets through, to be refused, if at all, further on.
    match extract_user_access_token(&input.headers) {
        Some(token) => {
            let tenant = validated_tenant.map_err(AuthRefusal::by_middleware)?;
            authenticate_session(resolver, input, &token, tenant, multi_tenant)
                .await
                .map_err(AuthRefusal::by_middleware)
        }
        None => {
            let tenant = validated_tenant.map_err(AuthRefusal::by_error_handler)?;
            if through == Through::Middleware {
                let mut props = InteractionProps::public();
                props.is_multi_tenant_request = multi_tenant;
                props.tenant_id = tenant;
                return Ok(props);
            }
            authenticate_anonymous(resolver, tenant, multi_tenant)
                .await
                .map_err(AuthRefusal::by_error_handler)
        }
    }
}

/// A request the MCP server makes for a member (`McpDelegationAuthorization.authorize`).
async fn authenticate_mcp_delegation(
    resolver: &dyn AuthResolver,
    headers: &HeaderMap,
    raw_token: &str,
) -> Result<InteractionProps, DbError> {
    if !resolver.is_mcp_oauth_enabled().await {
        return Err(DbError::NotAuthenticated(
            "The MCP delegation token is invalid or has expired.".to_string(),
        ));
    }
    if headers.contains_key(HEADER_API_KEY) {
        return Err(DbError::BadData(
            "A request cannot carry both an API key and an MCP delegation token.".to_string(),
        ));
    }
    let claims = resolver.verify_mcp_delegation(raw_token).await?;
    if resolver.is_user_blocked(&claims.user_id).await? {
        return Err(user_blocked());
    }
    let Some(project) = resolver.get_project(&claims.project_id).await? else {
        return Err(DbError::NotAuthenticated(
            "You are no longer a member of the project this MCP client is connected to."
                .to_string(),
        ));
    };
    if project.is_blocked {
        return Err(project_blocked());
    }

    let Some(tenant_perms) = resolver
        .get_user_tenant_permissions(&claims.user_id, &claims.project_id)
        .await?
    else {
        return Err(DbError::NotAuthenticated(
            "You are no longer a member of the project this MCP client is connected to."
                .to_string(),
        ));
    };
    resolver.project_is_active(&claims.project_id);
    resolver.person_is_active(&claims.user_id);
    let mut global_perms = resolver
        .get_user_global_permissions(&claims.user_id)
        .await?;
    global_perms.project_ids = vec![claims.project_id.to_ascii_lowercase()];
    let team_ids = resolver
        .get_user_team_ids(&claims.user_id, &claims.project_id)
        .await?;

    let mut props = InteractionProps::for_user(&claims.user_id, Some(&claims.project_id));
    props.is_master_admin = false; // Always a User request, never MasterAdmin!
    props.is_multi_tenant_request = false;
    props.is_read_only_credential = !claims.can_write;
    props.mcp_oauth_grant_id = Some(claims.grant_id);
    props.mcp_client_name = Some(claims.client_name);
    props.user_global_access_permission = Some(global_perms);
    props
        .user_tenant_access_permission
        .insert(claims.project_id.to_ascii_lowercase(), tenant_perms);
    props.user_team_ids = team_ids;
    props.current_plan = project.current_plan;
    props.is_subscription_unpaid = project.is_subscription_unpaid;
    Ok(props)
}

/// A request made with an `apikey` header (`ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware`).
async fn authenticate_api_key(
    resolver: &dyn AuthResolver,
    raw_key: &str,
    validated_tenant: Result<Option<String>, DbError>,
    multi_tenant: bool,
) -> Result<InteractionProps, DbError> {
    // Every API key is a UUID in its hyphenated form (`ObjectID.isValidUUID`); any other form,
    // even of a key's UUID, is no key.
    let raw_key = raw_key.trim();
    let key_uuid = Uuid::try_parse(raw_key)
        .ok()
        .filter(|_| raw_key.len() == 36)
        .ok_or_else(|| DbError::BadData("Invalid API Key".to_string()))?;
    let Some(resolved) = resolver.resolve_api_key(key_uuid).await? else {
        return Err(DbError::BadData("Invalid API Key".to_string()));
    };

    match resolved {
        ResolvedApiKey::Master {
            master_admin_user_id,
        } => {
            let validated_tenant = validated_tenant?;
            // The Master API Key acts as the instance's master admin, and is refused while there
            // is none (`ProjectMiddleware`).
            let user_id = master_admin_user_id.ok_or_else(|| {
                DbError::BadData(
                    "Master Admin user not found. Please make sure you have created a master admin user."
                        .to_string(),
                )
            })?;
            if let Some(project_id) = &validated_tenant {
                resolver.project_is_active(project_id);
            }
            let mut props = InteractionProps::master_admin(Some(user_id));
            props.tenant_id = validated_tenant;
            props.is_multi_tenant_request = multi_tenant;
            props.api_key_name = Some(MASTER_API_KEY_AUDIT_NAME.to_string());
            Ok(props)
        }
        ResolvedApiKey::Project {
            project_id,
            api_key_id,
            api_key_name,
            permissions,
            is_read_only,
        } => {
            let Some(project) = resolver.get_project(&project_id).await? else {
                return Err(tenant_not_found());
            };
            if project.is_blocked {
                return Err(project_blocked());
            }
            resolver.project_is_active(&project_id);
            // Node names the request after the key only when the key has a name
            // (`if (apiKeyRow.name)`).
            let name = Some(api_key_name).filter(|name| !name.is_empty());
            let mut props = InteractionProps::for_api_key(&project_id, &api_key_id, name);
            // The request is in the key's project. Node leaves the header on it, and `CommonAPI`
            // refuses the two together (`resolve_caller`); the middleware alone never asks.
            props.is_multi_tenant_request = false;
            props.is_read_only_credential = is_read_only;
            props.user_global_access_permission = Some(UserGlobalAccessPermission {
                project_ids: vec![project_id.to_ascii_lowercase()],
                global_permissions: API_KEY_GLOBAL_PERMISSIONS.map(String::from).to_vec(),
            });
            props
                .user_tenant_access_permission
                .insert(project_id.to_ascii_lowercase(), permissions);
            props.current_plan = project.current_plan;
            props.is_subscription_unpaid = project.is_subscription_unpaid;
            Ok(props)
        }
    }
}

/// A request with no credential at all: anonymous (`UserType.Public`).
async fn authenticate_anonymous(
    resolver: &dyn AuthResolver,
    validated_tenant: Option<String>,
    multi_tenant: bool,
) -> Result<InteractionProps, DbError> {
    let mut props = InteractionProps::public();
    props.is_multi_tenant_request = multi_tenant;
    if let Some(tid) = validated_tenant {
        let project = resolver
            .get_project(&tid)
            .await?
            .ok_or_else(tenant_not_found)?;
        if project.is_blocked {
            return Err(project_blocked());
        }
        props.tenant_id = Some(tid);
    }
    Ok(props)
}

/// A signed-in user's request, by their access token (`UserMiddleware.resolveRequestUser`).
async fn authenticate_session(
    resolver: &dyn AuthResolver,
    input: &AuthRequestInput,
    token: &str,
    validated_tenant: Option<String>,
    multi_tenant: bool,
) -> Result<InteractionProps, DbError> {
    let session = resolver
        .resolve_user_session(token)
        .await
        .map_err(invalid_access_token)?;
    if resolver.is_user_blocked(&session.user_id).await? {
        return Err(user_blocked());
    }
    resolver.person_is_active(&session.user_id);

    let mut props = if session.is_master_admin {
        let mut ma = InteractionProps::master_admin(Some(&session.user_id));
        ma.session_id = session.session_id.clone();
        ma
    } else {
        let mut u = InteractionProps::for_user(&session.user_id, validated_tenant.as_deref());
        u.session_id = session.session_id.clone();
        u
    };
    props.is_multi_tenant_request = multi_tenant;
    // Master admins are resolved as everyone else is (`UserMiddleware`): they hold their
    // permissions, and a project's own SSO requirement holds for them too. Only a blocked
    // project does not refuse them.
    let global = resolver
        .get_user_global_permissions(&session.user_id)
        .await?;

    if let Some(ref tid) = validated_tenant {
        let project = resolver
            .get_project(tid)
            .await?
            .ok_or_else(tenant_not_found)?;
        let tenant_perms = resolver
            .get_user_tenant_permissions(&session.user_id, tid)
            .await?;
        // A blocked project refuses its members, before its sign-in rules are asked. Someone
        // who is not a member is answered as they always are, and is not told the project
        // exists, let alone that it is blocked (`UserMiddleware`).
        if project.is_blocked && !session.is_master_admin && tenant_perms.is_some() {
            return Err(project_blocked());
        }
        if project.requires_sso {
            let sso = resolver
                .check_project_sso(&session.user_id, tid, &input.headers)
                .await?;
            if sso == SsoCheckStatus::Awaited {
                return Err(DbError::SsoRequired(SSO_REQUIRED_MESSAGE.to_string()));
            }
        }
        if tenant_perms.is_some() || session.is_master_admin {
            resolver.project_is_active(tid);
            props.current_plan = project.current_plan;
            props.is_subscription_unpaid = project.is_subscription_unpaid;
        }
        props.tenant_id = Some(tid.clone());
        if let Some(tp) = tenant_perms {
            props
                .user_tenant_access_permission
                .insert(tid.to_ascii_lowercase(), tp);
        }
        props.user_team_ids = resolver.get_user_team_ids(&session.user_id, tid).await?;
    } else if multi_tenant {
        populate_across_projects_access(
            resolver,
            &session.user_id,
            session.is_master_admin,
            &global.project_ids,
            &input.headers,
            &mut props,
        )
        .await?;
    }
    props.user_global_access_permission = Some(global);
    Ok(props)
}

/// Resolves project standing (`is_blocked`, `requires_sso`) and tenant permissions across
/// `project_ids` for cross-project reads (explicit `is-multi-tenant-query` requests and
/// tenantless `reads_as_oneself` reads on `CurrentUser`-readable tenant tables). Blocked
/// projects are omitted for non-master-admins and SSO-awaiting projects receive
/// `sso_sign_in_awaited_access()` so downstream RBAC skips them.
pub(crate) async fn populate_across_projects_access(
    resolver: &dyn AuthResolver,
    user_id: &str,
    is_master_admin: bool,
    project_ids: &[String],
    headers: &HeaderMap,
    props: &mut InteractionProps,
) -> Result<(), DbError> {
    for pid in project_ids {
        let Some(project) = resolver.get_project(pid).await? else {
            continue;
        };
        if project.is_blocked && !is_master_admin {
            continue;
        }
        if project.requires_sso {
            let sso = resolver.check_project_sso(user_id, pid, headers).await?;
            if sso == SsoCheckStatus::Awaited {
                props
                    .user_tenant_access_permission
                    .insert(pid.to_ascii_lowercase(), sso_sign_in_awaited_access());
                continue;
            }
        }
        if let Some(tp) = resolver.get_user_tenant_permissions(user_id, pid).await? {
            props
                .user_tenant_access_permission
                .insert(pid.to_ascii_lowercase(), tp);
        }
    }
    Ok(())
}

/// Reads the plan of every project that `props` reads `table` in across projects, where `rbac`
/// holds who reads the table to one: each project is then checked on its own plan (Node's
/// `CallerPlan.withPlanFor`), and one whose plan cannot be told is left out of the read.
pub async fn read_project_plans(
    resolver: &dyn AuthResolver,
    rbac: &RbacEngine,
    table: &PgTableDescriptor,
    props: &mut InteractionProps,
) {
    let is_held = props.tenant_id.is_none()
        && !props.is_master_admin
        && rbac.is_held_to_a_plan(table, DatabaseRequestType::Read);
    if !is_held {
        return;
    }
    let access = props.user_tenant_access_permission.iter();
    let projects: HashSet<String> = access
        .filter(|(_, access)| !access.is_sso_sign_in_awaited)
        .map(|(project, _)| project.trim().to_ascii_lowercase())
        .filter(|project| !project.is_empty())
        .collect();
    for project in projects {
        match resolver.get_current_plan(&project).await {
            Ok(Some(plan)) => {
                props.project_plans.insert(project, plan);
            }
            Ok(None) => {}
            Err(error) => {
                tracing::warn!(%error, "a read across projects leaves out one whose plan cannot be told");
            }
        }
    }
}

/// How many projects' sign-in rules one request reads at once.
const PROJECTS_ASKED_AT_ONCE: usize = 10;

/// Of `project_ids`, those that ask `user_id` for a single sign-on this request does not show
/// (`UserMiddleware.getProjectsAwaitingSsoSignIn`), in small letters; one that is gone is among
/// them. A route that reads projects as the server and tells a person about them tells such a
/// session a project's ID, its name and whether it is blocked, and nothing else. A rule that
/// cannot be read refuses the request.
pub async fn projects_awaiting_sso_sign_in(
    resolver: &dyn AuthResolver,
    user_id: &str,
    project_ids: &[String],
    headers: &HeaderMap,
) -> Result<HashSet<String>, DbError> {
    let mut asked: Vec<BoxFuture<'_, Result<Option<String>, DbError>>> = Vec::new();
    for project_id in project_ids {
        asked.push(Box::pin(async move {
            let is_awaited = match resolver.get_project(project_id).await? {
                Some(project) if !project.requires_sso => false,
                Some(_) => {
                    let sso = resolver.check_project_sso(user_id, project_id, headers);
                    sso.await? == SsoCheckStatus::Awaited
                }
                None => true,
            };
            Ok(is_awaited.then(|| project_id.to_ascii_lowercase()))
        }));
    }
    let answers: Vec<Option<String>> = stream::iter(asked)
        .buffer_unordered(PROJECTS_ASKED_AT_ONCE)
        .try_collect()
        .await?;
    Ok(answers.into_iter().flatten().collect())
}

// ============================================================================
// In-Memory AuthResolver for Comprehensive Unit & HTTP Integration Tests
// ============================================================================

#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
struct InMemoryAuthState {
    jwt_secret: String,
    mcp_oauth_enabled: bool,
    enterprise_edition: bool,
    master_api_key: Option<(Uuid, Option<String>)>,
    project_api_keys: HashMap<Uuid, ResolvedApiKey>,
    mcp_tokens: HashMap<String, McpDelegationClaims>,
    projects: HashMap<String, ProjectAuthState>,
    blocked_users: HashSet<String>,
    revoked_sessions: HashSet<String>,
    session_lookup_failure: Option<String>,
    sso_satisfied: HashSet<(String, String)>,
    global_perms: HashMap<String, UserGlobalAccessPermission>,
    tenant_perms: HashMap<(String, String), UserTenantAccessPermission>,
    team_ids: HashMap<(String, String), Vec<String>>,
    active: Vec<String>,
}

/// Deterministic in-memory `AuthResolver` supporting real HS256 JWT verification (`ou-crypto`),
/// MCP delegation, Master & Project API keys, blocked users/projects, and SSO enforcement.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug)]
pub struct InMemoryAuthResolver {
    state: RwLock<InMemoryAuthState>,
}

#[cfg(any(test, feature = "testkit"))]
impl Default for InMemoryAuthResolver {
    fn default() -> Self {
        Self::new("test-jwt-signing-secret")
    }
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryAuthResolver {
    /// Creates an `InMemoryAuthResolver` verifying HS256 JWTs with `jwt_secret`.
    pub fn new(jwt_secret: impl Into<String>) -> Self {
        Self {
            state: RwLock::new(InMemoryAuthState {
                jwt_secret: jwt_secret.into(),
                mcp_oauth_enabled: true,
                enterprise_edition: true,
                ..InMemoryAuthState::default()
            }),
        }
    }

    /// Toggles MCP OAuth delegation availability.
    pub fn set_mcp_oauth_enabled(&self, enabled: bool) {
        self.state.write().mcp_oauth_enabled = enabled;
    }

    /// Toggles Enterprise Edition status.
    pub fn set_enterprise_edition(&self, enabled: bool) {
        self.state.write().enterprise_edition = enabled;
    }

    /// Registers the instance-wide Master API Key.
    pub fn set_master_api_key(&self, key: Uuid, master_admin_user_id: Option<String>) {
        self.state.write().master_api_key = Some((key, master_admin_user_id));
    }

    /// Registers a project-scoped API key.
    pub fn add_project_api_key(
        &self,
        key: Uuid,
        project_id: impl Into<String>,
        api_key_id: impl Into<String>,
        api_key_name: impl Into<String>,
        permissions: UserTenantAccessPermission,
        is_read_only: bool,
    ) {
        self.state.write().project_api_keys.insert(
            key,
            ResolvedApiKey::Project {
                project_id: project_id.into().to_ascii_lowercase(),
                api_key_id: api_key_id.into().to_ascii_lowercase(),
                api_key_name: api_key_name.into(),
                permissions,
                is_read_only,
            },
        );
    }

    /// Registers a valid MCP delegation token.
    pub fn add_mcp_token(&self, token: impl Into<String>, claims: McpDelegationClaims) {
        self.state.write().mcp_tokens.insert(token.into(), claims);
    }

    /// Registers a project's standing (plan, unpaid, blocked, SSO).
    pub fn add_project(&self, project: ProjectAuthState) {
        self.state
            .write()
            .projects
            .insert(project.project_id.to_ascii_lowercase(), project);
    }

    /// Marks a user as blocked.
    pub fn block_user(&self, user_id: impl Into<String>) {
        self.state
            .write()
            .blocked_users
            .insert(user_id.into().to_ascii_lowercase());
    }

    /// The people and projects it was told are active since it was last asked, in that order.
    pub fn take_active(&self) -> Vec<String> {
        std::mem::take(&mut self.state.write().active)
    }

    /// Marks a session ID as revoked.
    pub fn revoke_session(&self, session_id: impl Into<String>) {
        self.state
            .write()
            .revoked_sessions
            .insert(session_id.into().to_ascii_lowercase());
    }

    /// Makes every session lookup fail as an unreachable session store does (`None` mends it).
    pub fn fail_session_lookups(&self, message: Option<String>) {
        self.state.write().session_lookup_failure = message;
    }

    /// Marks `(user_id, project_id)` as having satisfied SSO.
    pub fn mark_sso_satisfied(&self, user_id: impl Into<String>, project_id: impl Into<String>) {
        self.state.write().sso_satisfied.insert((
            user_id.into().to_ascii_lowercase(),
            project_id.into().to_ascii_lowercase(),
        ));
    }

    /// Sets global permissions for `user_id`.
    pub fn set_user_global_permissions(
        &self,
        user_id: impl Into<String>,
        perms: UserGlobalAccessPermission,
    ) {
        self.state
            .write()
            .global_perms
            .insert(user_id.into().to_ascii_lowercase(), perms);
    }

    /// Sets tenant permissions and team IDs for `(user_id, project_id)`.
    pub fn set_user_tenant_permissions(
        &self,
        user_id: impl Into<String>,
        project_id: impl Into<String>,
        perms: UserTenantAccessPermission,
        team_ids: Vec<String>,
    ) {
        let u = user_id.into().to_ascii_lowercase();
        let p = project_id.into().to_ascii_lowercase();
        let mut s = self.state.write();
        s.tenant_perms.insert((u.clone(), p.clone()), perms);
        s.team_ids.insert((u, p), team_ids);
    }

    /// Signs a valid HS256 user JWT matching this resolver's secret.
    pub fn sign_user_jwt(
        &self,
        claims: &UserSessionClaims,
    ) -> Result<String, ou_crypto::CryptoError> {
        let secret = self.state.read().jwt_secret.clone();
        ou_crypto::sign_hs256_jwt(claims, &secret)
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl AuthResolver for InMemoryAuthResolver {
    fn person_is_active(&self, user_id: &str) {
        self.state.write().active.push(user_id.to_string());
    }

    fn project_is_active(&self, project_id: &str) {
        self.state.write().active.push(project_id.to_string());
    }

    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.state.read().mcp_oauth_enabled
    }

    async fn is_enterprise_edition(&self) -> bool {
        self.state.read().enterprise_edition
    }

    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        let s = self.state.read();
        s.mcp_tokens.get(raw_token.trim()).cloned().ok_or_else(|| {
            DbError::NotAuthenticated(
                "The MCP delegation token is invalid or has expired.".to_string(),
            )
        })
    }

    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        let s = self.state.read();
        if let Some((master_key, ref uid)) = s.master_api_key {
            if timing_safe_equal(&key_uuid.to_string(), &master_key.to_string()) {
                return Ok(Some(ResolvedApiKey::Master {
                    master_admin_user_id: uid.clone(),
                }));
            }
        }
        Ok(s.project_api_keys.get(&key_uuid).cloned())
    }

    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        let s = self.state.read();
        if let Some(message) = &s.session_lookup_failure {
            return Err(DbError::Database(message.clone()));
        }
        let claims: UserSessionClaims =
            verify_hs256_jwt(raw_token, &s.jwt_secret).map_err(|_| {
                DbError::NotAuthenticated("Invalid or expired access token.".to_string())
            })?;
        if let Some(exp) = claims.exp {
            if chrono::Utc::now().timestamp() >= exp {
                return Err(DbError::NotAuthenticated(
                    "Access token has expired.".to_string(),
                ));
            }
        }
        if let Some(ref sid) = claims.session_id {
            if s.revoked_sessions.contains(&sid.to_ascii_lowercase()) {
                return Err(DbError::NotAuthenticated(
                    "The session this access token belongs to has ended: it was signed out or revoked."
                        .to_string(),
                ));
            }
        }
        Ok(claims)
    }

    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        Ok(self
            .state
            .read()
            .blocked_users
            .contains(&user_id.to_ascii_lowercase()))
    }

    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        Ok(self
            .state
            .read()
            .projects
            .get(&project_id.to_ascii_lowercase())
            .cloned())
    }

    async fn get_current_plan(&self, project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        let project = self.get_project(project_id).await?;
        Ok(project.and_then(|project| {
            project.current_plan.map(|plan| ProjectPlan {
                plan,
                is_subscription_unpaid: project.is_subscription_unpaid,
            })
        }))
    }

    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        if headers.contains_key("x-sso-verified") {
            return Ok(SsoCheckStatus::Satisfied);
        }
        let s = self.state.read();
        if s.sso_satisfied.contains(&(
            user_id.to_ascii_lowercase(),
            project_id.to_ascii_lowercase(),
        )) {
            Ok(SsoCheckStatus::Satisfied)
        } else {
            Ok(SsoCheckStatus::Awaited)
        }
    }

    async fn sso_shown(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoShown, DbError> {
        let project = self.get_project(project_id).await?;
        if project.is_some_and(|project| !project.requires_sso) {
            return Ok(SsoShown::NotAsked);
        }
        Ok(
            match self.check_project_sso(user_id, project_id, headers).await? {
                SsoCheckStatus::Awaited => SsoShown::Awaited,
                SsoCheckStatus::Satisfied => SsoShown::Shown(SsoEvidence {
                    provider_type: "ProjectSSO".to_string(),
                    provider_id: None,
                    expires_at: Utc::now() + chrono::Duration::hours(1),
                    captured_at: Some(Utc::now()),
                }),
            },
        )
    }

    async fn is_sso_satisfied_by(
        &self,
        _user_id: &str,
        project_id: &str,
        evidence: Option<&SsoEvidence>,
    ) -> Result<bool, DbError> {
        let project = self.get_project(project_id).await?;
        Ok(project.is_some_and(|project| !project.requires_sso)
            || evidence.is_some_and(|evidence| evidence.expires_at > Utc::now()))
    }

    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        Ok(self
            .state
            .read()
            .global_perms
            .get(&user_id.to_ascii_lowercase())
            .cloned()
            .unwrap_or_default())
    }

    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        Ok(self
            .state
            .read()
            .tenant_perms
            .get(&(
                user_id.to_ascii_lowercase(),
                project_id.to_ascii_lowercase(),
            ))
            .cloned())
    }

    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        Ok(self
            .state
            .read()
            .team_ids
            .get(&(
                user_id.to_ascii_lowercase(),
                project_id.to_ascii_lowercase(),
            ))
            .cloned()
            .unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;
    use ou_db_pg::{find_table, InMemoryPgExecutor, PgService, PgServiceConfig, UserType};
    use serde_json::{json, Map, Value};
    use std::sync::Arc;

    const P1: &str = "11111111-1111-4111-8111-111111111111";
    const P2: &str = "22222222-2222-4222-8222-222222222222";
    const U1: &str = "33333333-3333-4333-8333-333333333333";
    const K1: &str = "44444444-4444-4444-8444-444444444444";
    const MK: &str = "55555555-5555-4555-8555-555555555555";
    const T1: &str = "66666666-6666-4666-8666-666666666666";

    fn setup_resolver() -> Result<InMemoryAuthResolver, Box<dyn std::error::Error>> {
        let r = InMemoryAuthResolver::new("jwt-secret-test");
        r.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        r.add_project(ProjectAuthState {
            project_id: P2.into(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: true,
        });
        r.set_master_api_key(Uuid::parse_str(MK)?, Some(U1.into()));
        r.add_project_api_key(
            Uuid::parse_str(K1)?,
            P1,
            "99999999-9999-4999-8999-999999999999",
            "CI Deploy Key",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        r.set_user_global_permissions(
            U1,
            UserGlobalAccessPermission {
                project_ids: vec![P1.into(), P2.into()],
                global_permissions: vec!["CurrentUser".into()],
            },
        );
        r.set_user_tenant_permissions(
            U1,
            P1,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec![T1.into()],
        );
        r.set_user_tenant_permissions(
            U1,
            P2,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ReadProjectIncident")],
                is_sso_sign_in_awaited: false,
            },
            vec![],
        );
        Ok(r)
    }

    #[test]
    fn project_id_precedence_and_cookie_parsing() -> Result<(), Box<dyn std::error::Error>> {
        // 6-level ProjectMiddleware.getProjectId priority
        let mut inp = AuthRequestInput {
            body: Some(
                json!({"projectId": "body-p"})
                    .as_object()
                    .cloned()
                    .ok_or("b")?,
            ),
            ..AuthRequestInput::default()
        };
        assert_eq!(extract_project_id_raw(&inp).as_deref(), Some("body-p"));

        inp.headers
            .insert(HEADER_PROJECT_ID, HeaderValue::from_static("hdr-proj"));
        assert_eq!(extract_project_id_raw(&inp).as_deref(), Some("hdr-proj"));

        inp.headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static("hdr-ten"));
        assert_eq!(extract_project_id_raw(&inp).as_deref(), Some("hdr-ten"));

        inp.query_params.insert("tenantid".into(), "qry-ten".into());
        assert_eq!(extract_project_id_raw(&inp).as_deref(), Some("qry-ten"));

        inp.path_params.insert("tenantid".into(), "path-ten".into());
        assert_eq!(extract_project_id_raw(&inp).as_deref(), Some("path-ten"));

        inp.path_params
            .insert("projectId".into(), "path-proj".into());
        assert_eq!(extract_project_id_raw(&inp).as_deref(), Some("path-proj"));

        // Cookie takes precedence over Authorization: Bearer
        let mut h = HeaderMap::new();
        h.insert(
            "authorization",
            HeaderValue::from_static("Bearer bearer-tok"),
        );
        assert_eq!(extract_user_access_token(&h).as_deref(), Some("bearer-tok"));
        h.insert(
            "cookie",
            HeaderValue::from_static("other=1; user-token=cookie-tok; theme=dark"),
        );
        assert_eq!(extract_user_access_token(&h).as_deref(), Some("cookie-tok"));
        Ok(())
    }

    #[tokio::test]
    async fn full_auth_precedence_mcp_apikey_jwt_sso_and_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;

        // 1. MCP Delegation: exclusive, rejects if apikey also present, ignores tenant/multi-tenant, sets read-only
        resolver.add_mcp_token(
            "mcp-ro-tok",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777777".into(),
                client_id: "claude".into(),
                client_name: "Claude Desktop".into(),
                user_id: U1.into(),
                project_id: P1.into(),
                can_write: false,
            },
        );
        let mut mcp_both = AuthRequestInput::default();
        mcp_both.headers.insert(
            HEADER_MCP_DELEGATION,
            HeaderValue::from_static("mcp-ro-tok"),
        );
        mcp_both
            .headers
            .insert(HEADER_API_KEY, HeaderValue::from_static(K1));
        assert_eq!(
            authenticate_request(&resolver, &mcp_both)
                .await
                .err()
                .ok_or("400")?
                .http_status(),
            400
        );

        let mut mcp_ok = AuthRequestInput::default();
        mcp_ok.headers.insert(
            HEADER_MCP_DELEGATION,
            HeaderValue::from_static("mcp-ro-tok"),
        );
        mcp_ok
            .headers
            .insert(HEADER_MULTI_TENANT, HeaderValue::from_static("true"));
        mcp_ok
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P2));
        let mcp_props = authenticate_request(&resolver, &mcp_ok).await?;
        assert_eq!(mcp_props.tenant_id.as_deref(), Some(P1));
        assert!(!mcp_props.is_multi_tenant_request);
        assert!(!mcp_props.is_master_admin);
        assert!(mcp_props.is_read_only_credential);
        assert_eq!(mcp_props.mcp_client_name.as_deref(), Some("Claude Desktop"));

        // Invalid MCP token returns 401 (never falls through)
        let mut mcp_bad = AuthRequestInput::default();
        mcp_bad
            .headers
            .insert(HEADER_MCP_DELEGATION, HeaderValue::from_static("bogus"));
        assert_eq!(
            authenticate_request(&resolver, &mcp_bad)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        // 2. Mutual exclusion between tenantid and is-multi-tenant-query -> 400
        let mut both_mt = AuthRequestInput::default();
        both_mt
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P1));
        both_mt
            .headers
            .insert(HEADER_MULTI_TENANT, HeaderValue::from_static("true"));
        assert_eq!(
            authenticate_request(&resolver, &both_mt)
                .await
                .err()
                .ok_or("400")?
                .http_status(),
            400
        );

        // 3. API Key: empty/non-UUID/unknown -> 400 "Invalid API Key"; Project Key pins project; Master Key -> MasterAdmin
        for bad_val in [
            "",
            "not-a-uuid",
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
            // K1, but not in the hyphenated form Node takes.
            "44444444444444444444444444444444",
            "{44444444-4444-4444-8444-444444444444}",
            "urn:uuid:44444444-4444-4444-8444-444444444444",
        ] {
            let mut bad_key = AuthRequestInput::default();
            bad_key
                .headers
                .insert(HEADER_API_KEY, HeaderValue::from_str(bad_val)?);
            let err = authenticate_request(&resolver, &bad_key)
                .await
                .err()
                .ok_or("expected 400")?;
            assert_eq!(err.http_status(), 400);
            assert_eq!(err.to_string(), "Invalid API Key");
        }

        let mut proj_key = AuthRequestInput::default();
        proj_key
            .headers
            .insert(HEADER_API_KEY, HeaderValue::from_static(K1));
        proj_key
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P2));
        let pk_props = authenticate_request(&resolver, &proj_key).await?;
        assert_eq!(pk_props.user_type, UserType::Api);
        assert_eq!(pk_props.tenant_id.as_deref(), Some(P1)); // Credential wins over tenantid header!
        assert_eq!(pk_props.api_key_name.as_deref(), Some("CI Deploy Key"));
        // Every project API key holds Node's default global permissions, in its project only:
        // `AuthenticatedRequest` and `CurrentUser` let it create a File, as in Node.
        assert_eq!(
            pk_props.user_global_access_permission,
            Some(UserGlobalAccessPermission {
                project_ids: vec![P1.to_string()],
                global_permissions: vec![
                    "Public".to_string(),
                    "User".to_string(),
                    "CurrentUser".to_string(),
                    "AuthenticatedRequest".to_string(),
                ],
            })
        );

        let mut master_key = AuthRequestInput::default();
        master_key
            .headers
            .insert(HEADER_API_KEY, HeaderValue::from_static(MK));
        let mk_props = authenticate_request(&resolver, &master_key).await?;
        assert!(mk_props.is_master_admin);
        assert_eq!(mk_props.user_type, UserType::MasterAdmin);
        assert_eq!(
            mk_props.api_key_name.as_deref(),
            Some(MASTER_API_KEY_AUDIT_NAME)
        );

        // 4. User JWT: single-tenant OK, unknown tenant -> 405, SSO required -> 406, multi-tenant marks SSO awaited, anonymous -> Public
        let jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: Some("sess-1".into()),
            is_master_admin: false,
            exp: Some(chrono::Utc::now().timestamp() + 3600),
        })?;

        let mut user_req = AuthRequestInput::default();
        user_req.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {jwt}"))?,
        );
        user_req
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P1));
        let u_props = authenticate_request(&resolver, &user_req).await?;
        assert_eq!(u_props.user_type, UserType::User);
        assert_eq!(u_props.user_team_ids, vec![T1]);

        // Unknown tenant -> 405 TenantNotFound
        let mut unknown_t = AuthRequestInput::default();
        unknown_t.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {jwt}"))?,
        );
        unknown_t.headers.insert(
            HEADER_TENANT_ID,
            HeaderValue::from_static("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"),
        );
        assert_eq!(
            authenticate_request(&resolver, &unknown_t)
                .await
                .err()
                .ok_or("405")?
                .http_status(),
            405
        );

        // SSO required -> 406 SsoAuthorizationException
        let mut sso_req = AuthRequestInput::default();
        sso_req.headers.insert(
            "cookie",
            HeaderValue::from_str(&format!("user-token={jwt}"))?,
        );
        sso_req
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P2));
        assert_eq!(
            authenticate_request(&resolver, &sso_req)
                .await
                .err()
                .ok_or("406")?
                .http_status(),
            406
        );

        // Multi-tenant request includes P1 active & P2 marked is_sso_sign_in_awaited
        let mut mt_req = AuthRequestInput::default();
        mt_req.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {jwt}"))?,
        );
        mt_req
            .headers
            .insert(HEADER_MULTI_TENANT, HeaderValue::from_static("true"));
        let mt_props = authenticate_request(&resolver, &mt_req).await?;
        assert!(mt_props.is_multi_tenant_request);
        assert!(
            !mt_props
                .tenant_access(P1)
                .ok_or("p1")?
                .is_sso_sign_in_awaited
        );
        // P2's set is Node's: the SSO marker alone, with no labels, team or scope.
        let awaiting = mt_props.tenant_access(P2).ok_or("p2")?;
        assert!(awaiting.is_sso_sign_in_awaited);
        let marker = UserPermission {
            permission: "UnAuthorizedSsoUser".to_string(),
            label_ids: Vec::new(),
            is_block_permission: false,
            scope: None,
            team_id: None,
            team_name: None,
        };
        assert_eq!(awaiting.permissions, [marker]);

        // Blocked project -> 403 Forbidden
        resolver.add_project(ProjectAuthState {
            project_id: P2.into(),
            is_blocked: true,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        assert_eq!(
            authenticate_request(&resolver, &sso_req)
                .await
                .err()
                .ok_or("403")?
                .http_status(),
            403
        );

        // Revoked session -> 401
        resolver.revoke_session("sess-1");
        assert_eq!(
            authenticate_request(&resolver, &user_req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        // Anonymous request -> Public
        let anon_props = authenticate_request(&resolver, &AuthRequestInput::default()).await?;
        assert!(anon_props.is_anonymous());
        assert_eq!(anon_props.user_type, UserType::Public);

        Ok(())
    }

    #[tokio::test]
    async fn auth_edge_cases_mcp_disabled_blocked_users_expired_jwt_and_master_admin_jwt(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let _ = InMemoryAuthResolver::default();
        resolver.set_enterprise_edition(false);

        // 1. MCP disabled -> 401; MCP user blocked -> 401; MCP project blocked -> 403; MCP non-member -> 401
        resolver.add_mcp_token(
            "mcp-valid",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777777".into(),
                client_id: "c1".into(),
                client_name: "Client".into(),
                user_id: U1.into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        resolver.set_mcp_oauth_enabled(false);
        let mut req = AuthRequestInput::default();
        req.headers
            .insert(HEADER_MCP_DELEGATION, HeaderValue::from_static("mcp-valid"));
        assert_eq!(
            authenticate_request(&resolver, &req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );
        resolver.set_mcp_oauth_enabled(true);

        // Non-member on MCP -> 401
        resolver.add_mcp_token(
            "mcp-nonmember",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777778".into(),
                client_id: "c1".into(),
                client_name: "Client".into(),
                user_id: "cccccccc-cccc-4ccc-8ccc-cccccccccccc".into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        let mut nm_req = AuthRequestInput::default();
        nm_req.headers.insert(
            HEADER_MCP_DELEGATION,
            HeaderValue::from_static("mcp-nonmember"),
        );
        assert_eq!(
            authenticate_request(&resolver, &nm_req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        // Blocked user on MCP & JWT -> 401
        let blocked_uid = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        resolver.block_user(blocked_uid);
        resolver.add_mcp_token(
            "mcp-blocked-user",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777779".into(),
                client_id: "c1".into(),
                client_name: "Client".into(),
                user_id: blocked_uid.into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        let mut bu_req = AuthRequestInput::default();
        bu_req.headers.insert(
            HEADER_MCP_DELEGATION,
            HeaderValue::from_static("mcp-blocked-user"),
        );
        assert_eq!(
            authenticate_request(&resolver, &bu_req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        let blocked_jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: blocked_uid.into(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let mut bjwt_req = AuthRequestInput::default();
        bjwt_req.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {blocked_jwt}"))?,
        );
        assert_eq!(
            authenticate_request(&resolver, &bjwt_req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        // 2. Expired JWT & malformed JWT -> 401
        let expired_jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: false,
            exp: Some(1),
        })?;
        let mut exp_req = AuthRequestInput::default();
        exp_req.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {expired_jwt}"))?,
        );
        assert_eq!(
            authenticate_request(&resolver, &exp_req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );
        let mut bad_jwt_req = AuthRequestInput::default();
        bad_jwt_req.headers.insert(
            "authorization",
            HeaderValue::from_static("Bearer not.a.jwt"),
        );
        assert_eq!(
            authenticate_request(&resolver, &bad_jwt_req)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        // 3. Master Admin JWT: a project's own SSO requirement holds for them too (406)
        let ma_jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: true,
            exp: Some(chrono::Utc::now().timestamp() + 3600),
        })?;
        let mut ma_req = AuthRequestInput::default();
        ma_req.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {ma_jwt}"))?,
        );
        ma_req
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P2));
        ma_req
            .headers
            .insert("x-request-id", HeaderValue::from_static("deadbeef-1234"));
        assert_eq!(
            authenticate_request(&resolver, &ma_req)
                .await
                .err()
                .ok_or("406")?
                .http_status(),
            406
        );
        resolver.mark_sso_satisfied(U1, P2);
        let ma_props = authenticate_request(&resolver, &ma_req).await?;
        assert!(ma_props.is_master_admin);
        assert_eq!(ma_props.user_type, UserType::MasterAdmin);
        assert!(!ma_props.is_enterprise_edition);
        assert_eq!(ma_props.request_id.as_deref(), Some("deadbeef-1234"));

        // 4. SSO satisfied via mark_sso_satisfied or x-sso-verified header + tenantless user JWT
        let u_jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        resolver.mark_sso_satisfied(U1, P2);
        let mut sso_ok = AuthRequestInput::default();
        sso_ok.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {u_jwt}"))?,
        );
        sso_ok
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P2));
        assert!(authenticate_request(&resolver, &sso_ok).await.is_ok());

        // Tenantless user JWT
        let mut tenantless = AuthRequestInput::default();
        tenantless.headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {u_jwt}"))?,
        );
        let tl_props = authenticate_request(&resolver, &tenantless).await?;
        assert!(tl_props.tenant_id.is_none());
        assert!(tl_props.user_global_access_permission.is_some());

        // 5. Anonymous caller with valid tenant (OK), unknown tenant (405), and blocked project (403)
        let mut anon_p1 = AuthRequestInput::default();
        anon_p1
            .headers
            .insert(HEADER_TENANT_ID, HeaderValue::from_static(P1));
        assert_eq!(
            authenticate_request(&resolver, &anon_p1)
                .await?
                .tenant_id
                .as_deref(),
            Some(P1)
        );
        let mut anon_unknown = AuthRequestInput::default();
        anon_unknown.headers.insert(
            HEADER_TENANT_ID,
            HeaderValue::from_static("eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee"),
        );
        assert_eq!(
            authenticate_request(&resolver, &anon_unknown)
                .await
                .err()
                .ok_or("405")?
                .http_status(),
            405
        );

        // Blocked project on anonymous, API key, and MCP -> 403
        resolver.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: true,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        assert_eq!(
            authenticate_request(&resolver, &anon_p1)
                .await
                .err()
                .ok_or("403")?
                .http_status(),
            403
        );
        let mut key_blocked = AuthRequestInput::default();
        key_blocked
            .headers
            .insert(HEADER_API_KEY, HeaderValue::from_static(K1));
        assert_eq!(
            authenticate_request(&resolver, &key_blocked)
                .await
                .err()
                .ok_or("403")?
                .http_status(),
            403
        );
        assert_eq!(
            authenticate_request(&resolver, &req)
                .await
                .err()
                .ok_or("403")?
                .http_status(),
            403
        );

        // Empty bearer token returns None
        let mut empty_b = HeaderMap::new();
        empty_b.insert("authorization", HeaderValue::from_static("Bearer   "));
        assert!(extract_user_access_token(&empty_b).is_none());

        // Non-UTF8 MCP delegation header -> 401 NotAuthenticated
        let mut bad_utf8 = AuthRequestInput::default();
        bad_utf8
            .headers
            .insert(HEADER_MCP_DELEGATION, HeaderValue::from_bytes(b"\xff\xfe")?);
        assert_eq!(
            authenticate_request(&resolver, &bad_utf8)
                .await
                .err()
                .ok_or("401")?
                .http_status(),
            401
        );

        Ok(())
    }

    /// Signs a live session for `user_id` with `resolver`'s secret.
    fn bearer(
        resolver: &InMemoryAuthResolver,
        user_id: &str,
        is_master_admin: bool,
    ) -> Result<HeaderValue, Box<dyn std::error::Error>> {
        let jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user_id.into(),
            session_id: Some(format!("session-of-{user_id}")),
            is_master_admin,
            exp: Some(chrono::Utc::now().timestamp() + 3600),
        })?;
        Ok(HeaderValue::from_str(&format!("Bearer {jwt}"))?)
    }

    /// A request carrying `headers`.
    fn request(headers: &[(&'static str, HeaderValue)]) -> AuthRequestInput {
        let mut input = AuthRequestInput::default();
        for (name, value) in headers {
            input.headers.append(*name, value.clone());
        }
        input
    }

    /// What `authenticate_request` refuses `input` with: its status and message.
    async fn refusal(
        resolver: &InMemoryAuthResolver,
        input: &AuthRequestInput,
    ) -> Result<(u16, String), Box<dyn std::error::Error>> {
        let err = authenticate_request(resolver, input)
            .await
            .err()
            .ok_or("the request was let in")?;
        Ok((err.http_status(), err.to_string()))
    }

    #[tokio::test]
    async fn refusals_carry_the_messages_node_sends() -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let p1 = HeaderValue::from_static(P1);
        let p2 = HeaderValue::from_static(P2);

        // A project the person must sign in to with SSO: the dashboard offers the SSO sign-in
        // only on this exact message.
        let member = bearer(&resolver, U1, false)?;
        let sso = refusal(
            &resolver,
            &request(&[
                ("authorization", member.clone()),
                (HEADER_TENANT_ID, p2.clone()),
            ]),
        )
        .await?;
        assert_eq!(sso, (406, "SSO Authorization Required".to_string()));

        // A project that does not exist.
        let unknown = refusal(
            &resolver,
            &request(&[
                ("authorization", member.clone()),
                (
                    HEADER_TENANT_ID,
                    HeaderValue::from_static("bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"),
                ),
            ]),
        )
        .await?;
        assert_eq!(unknown, (405, "Invalid tenantId".to_string()));

        // One project, or all of them: never both.
        let both = refusal(
            &resolver,
            &request(&[
                (HEADER_TENANT_ID, p1.clone()),
                (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
            ]),
        )
        .await?;
        assert_eq!(both, (400, WITH_PROJECT_MESSAGE.to_string()));
        assert!(both
            .1
            .starts_with("A request is made in one project, or across all"));

        // Every token that cannot be used answers alike, whatever was wrong with it.
        let expired = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: false,
            exp: Some(1),
        })?;
        let revoked = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: Some("signed-out-session".into()),
            is_master_admin: false,
            exp: None,
        })?;
        resolver.revoke_session("signed-out-session");
        for token in [
            "Bearer not.a.jwt".to_string(),
            format!("Bearer {expired}"),
            format!("Bearer {revoked}"),
        ] {
            let refused = refusal(
                &resolver,
                &request(&[("authorization", HeaderValue::from_str(&token)?)]),
            )
            .await?;
            assert_eq!(
                refused,
                (
                    401,
                    "AccessToken is invalid or expired. Please refresh your token.".to_string()
                )
            );
        }

        // A session store that cannot be read is not an invalid token: it fails as itself.
        resolver.fail_session_lookups(Some("the session store is down".into()));
        let down = refusal(
            &resolver,
            &request(&[("authorization", bearer(&resolver, U1, false)?)]),
        )
        .await?;
        assert_eq!(down, (500, "the session store is down".to_string()));
        resolver.fail_session_lookups(None);

        // A blocked person, by session and by MCP client.
        let blocked_user = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        resolver.block_user(blocked_user);
        resolver.add_mcp_token(
            "mcp-of-blocked-user",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777777".into(),
                client_id: "client".into(),
                client_name: "Client".into(),
                user_id: blocked_user.into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        let user_blocked_message =
            "Your account has been blocked. Please contact your administrator.".to_string();
        let by_session = refusal(
            &resolver,
            &request(&[("authorization", bearer(&resolver, blocked_user, false)?)]),
        )
        .await?;
        assert_eq!(by_session, (401, user_blocked_message.clone()));
        let by_mcp = refusal(
            &resolver,
            &request(&[(
                HEADER_MCP_DELEGATION,
                HeaderValue::from_static("mcp-of-blocked-user"),
            )]),
        )
        .await?;
        assert_eq!(by_mcp, (401, user_blocked_message));

        // A blocked project, by session, API key, MCP client and anonymously: the dashboard
        // shows the project's notice, not the Forbidden page, only on this exact message.
        resolver.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: true,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.add_mcp_token(
            "mcp-of-member",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777778".into(),
                client_id: "client".into(),
                client_name: "Client".into(),
                user_id: U1.into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        let project_blocked = (
            403,
            "This project has been blocked. Please contact your administrator.".to_string(),
        );
        for input in [
            request(&[
                ("authorization", bearer(&resolver, U1, false)?),
                (HEADER_TENANT_ID, p1.clone()),
            ]),
            request(&[(HEADER_API_KEY, HeaderValue::from_static(K1))]),
            request(&[(
                HEADER_MCP_DELEGATION,
                HeaderValue::from_static("mcp-of-member"),
            )]),
            request(&[(HEADER_TENANT_ID, p1.clone())]),
        ] {
            assert_eq!(refusal(&resolver, &input).await?, project_blocked);
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_blocked_project_refuses_only_its_members() -> Result<(), Box<dyn std::error::Error>>
    {
        let resolver = setup_resolver()?;
        resolver.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: true,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let p1 = HeaderValue::from_static(P1);

        // A member is told the project is blocked.
        let member = request(&[
            ("authorization", bearer(&resolver, U1, false)?),
            (HEADER_TENANT_ID, p1.clone()),
        ]);
        assert_eq!(refusal(&resolver, &member).await?.0, 403);

        // Someone who is not a member is answered as they always are: signed in, holding
        // nothing in the project, and not told it is blocked.
        let stranger = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        let props = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", bearer(&resolver, stranger, false)?),
                (HEADER_TENANT_ID, p1),
            ]),
        )
        .await?;
        assert_eq!(props.user_type, UserType::User);
        assert_eq!(props.tenant_id.as_deref(), Some(P1));
        assert!(props.user_tenant_access_permission.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_master_admin_is_resolved_as_node_resolves_one(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let admin = bearer(&resolver, U1, true)?;

        // In a project: their permissions and teams there, and the project's plan.
        let in_p1 = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", admin.clone()),
                (HEADER_TENANT_ID, HeaderValue::from_static(P1)),
            ]),
        )
        .await?;
        assert_eq!(in_p1.user_type, UserType::MasterAdmin);
        assert!(in_p1.is_master_admin);
        assert_eq!(in_p1.tenant_id.as_deref(), Some(P1));
        assert_eq!(in_p1.current_plan, Some(PlanType::Enterprise));
        assert_eq!(in_p1.user_team_ids, vec![T1.to_string()]);
        assert!(in_p1.tenant_access(P1).is_some());
        assert_eq!(
            in_p1
                .user_global_access_permission
                .as_ref()
                .map(|g| g.project_ids.clone()),
            Some(vec![P1.to_string(), P2.to_string()])
        );

        // A project's own SSO requirement holds for a master admin too.
        let in_p2 = request(&[
            ("authorization", admin.clone()),
            (HEADER_TENANT_ID, HeaderValue::from_static(P2)),
        ]);
        assert_eq!(
            refusal(&resolver, &in_p2).await?,
            (406, SSO_REQUIRED_MESSAGE.to_string())
        );

        // Across their projects: each one's permissions, P2 awaiting its SSO sign-in, and a
        // blocked project still theirs to open.
        resolver.add_project(ProjectAuthState {
            project_id: P1.into(),
            is_blocked: true,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let across = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", admin.clone()),
                (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
            ]),
        )
        .await?;
        assert!(across.is_multi_tenant_request);
        assert!(!across.tenant_access(P1).ok_or("p1")?.is_sso_sign_in_awaited);
        assert!(across.tenant_access(P2).ok_or("p2")?.is_sso_sign_in_awaited);

        // Nowhere in particular: their global permissions.
        let nowhere =
            authenticate_request(&resolver, &request(&[("authorization", admin)])).await?;
        assert!(nowhere.user_global_access_permission.is_some());
        assert!(nowhere.user_tenant_access_permission.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn the_master_api_key_needs_a_master_admin() -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let master_key = request(&[(HEADER_API_KEY, HeaderValue::from_static(MK))]);
        let props = authenticate_request(&resolver, &master_key).await?;
        assert_eq!(props.user_id.as_deref(), Some(U1));

        resolver.set_master_api_key(Uuid::parse_str(MK)?, None);
        assert_eq!(
            refusal(&resolver, &master_key).await?,
            (
                400,
                "Master Admin user not found. Please make sure you have created a master admin user."
                    .to_string()
            )
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_repeated_header_is_read_as_node_reads_it() -> Result<(), Box<dyn std::error::Error>>
    {
        let resolver = setup_resolver()?;

        // One request ID is kept; Node joins two into one value that is not a request ID.
        let id = HeaderValue::from_static("deadbeef-0001");
        let once =
            authenticate_request(&resolver, &request(&[("x-request-id", id.clone())])).await?;
        assert_eq!(once.request_id.as_deref(), Some("deadbeef-0001"));
        let twice = authenticate_request(
            &resolver,
            &request(&[("x-request-id", id.clone()), ("x-request-id", id)]),
        )
        .await?;
        assert_eq!(twice.request_id, None);

        // Two API keys, even one key twice, are not an API key.
        let key = HeaderValue::from_static(K1);
        assert_eq!(
            refusal(
                &resolver,
                &request(&[(HEADER_API_KEY, key.clone()), (HEADER_API_KEY, key)])
            )
            .await?,
            (400, "Invalid API Key".to_string())
        );

        // Two project IDs are not a project ID.
        let p1 = HeaderValue::from_static(P1);
        let two_projects = request(&[(HEADER_TENANT_ID, p1.clone()), (HEADER_TENANT_ID, p1)]);
        assert_eq!(refusal(&resolver, &two_projects).await?.0, 400);

        // Two MCP tokens are not a token; one, with the spaces Node's parser drops, is.
        resolver.add_mcp_token(
            "mcp-token",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777777".into(),
                client_id: "client".into(),
                client_name: "Client".into(),
                user_id: U1.into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        let token = HeaderValue::from_static(" mcp-token\t");
        let one_token = request(&[(HEADER_MCP_DELEGATION, token.clone())]);
        assert_eq!(
            authenticate_request(&resolver, &one_token)
                .await?
                .tenant_id
                .as_deref(),
            Some(P1)
        );
        let two_tokens = request(&[
            (HEADER_MCP_DELEGATION, token.clone()),
            (HEADER_MCP_DELEGATION, token),
        ]);
        assert_eq!(refusal(&resolver, &two_tokens).await?.0, 401);

        // Of repeated Authorization headers Node keeps the first.
        let first_wins = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", bearer(&resolver, U1, false)?),
                (
                    "authorization",
                    HeaderValue::from_static("Bearer not.a.jwt"),
                ),
            ]),
        )
        .await?;
        assert_eq!(first_wins.user_id.as_deref(), Some(U1));

        // Node reads a header's bytes as Latin-1: an Authorization header that is not ASCII is
        // a token that does not verify (401), not a request without one.
        let latin1 = HeaderValue::from_bytes(b"Bearer caf\xe9")?;
        assert_eq!(
            refusal(&resolver, &request(&[("authorization", latin1)])).await?,
            (401, INVALID_ACCESS_TOKEN_MESSAGE.to_string())
        );
        Ok(())
    }

    #[test]
    fn the_user_token_cookie_is_read_as_cookie_parser_reads_it(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cookie = |lines: &[&'static [u8]]| -> Result<Option<String>, http::Error> {
            let mut headers = HeaderMap::new();
            for line in lines {
                headers.append(http::header::COOKIE, HeaderValue::from_bytes(line)?);
            }
            Ok(extract_cookie_value(&headers, COOKIE_USER_TOKEN))
        };
        let token = |v: &str| Some(v.to_string());

        // A browser on HTTP/2 sends each cookie in a header of its own; Node joins them.
        assert_eq!(cookie(&[b"theme=dark", b"user-token=abc"])?, token("abc"));
        // The first pair of the name wins, an empty one too.
        assert_eq!(cookie(&[b"user-token=a; user-token=b"])?, token("a"));
        assert_eq!(cookie(&[b"user-token=; user-token=b"])?, token(""));
        // A pair without `=` is skipped; spaces and tabs around a name or value are not part of it.
        assert_eq!(
            cookie(&[b"flag; \tuser-token \t= \tabc\t ;x=1"])?,
            token("abc")
        );
        // One pair of double quotes around the value goes; a lone one leaves nothing.
        assert_eq!(cookie(&[b"user-token=\"abc\""])?, token("abc"));
        assert_eq!(cookie(&[b"user-token=\"\"abc\"\""])?, token("\"abc\""));
        assert_eq!(cookie(&[b"user-token=\""])?, token(""));
        assert_eq!(cookie(&[b"user-token=\"abc"])?, token("\"abc"));
        // `%`-escapes are decoded as decodeURIComponent decodes them, or kept when they do not.
        assert_eq!(cookie(&[b"user-token=a%2Eb%20c%C3%A9"])?, token("a.b cé"));
        assert_eq!(cookie(&[b"user-token=a%2"])?, token("a%2"));
        assert_eq!(cookie(&[b"user-token=a%zz"])?, token("a%zz"));
        assert_eq!(cookie(&[b"user-token=%C3"])?, token("%C3"));
        assert_eq!(cookie(&[b"user-token=%C3x"])?, token("%C3x"));
        // Bytes above 0x7f are Latin-1, as Node reads a header.
        assert_eq!(cookie(&[b"user-token=caf\xe9"])?, token("café"));
        assert_eq!(cookie(&[b"other=1"])?, None);
        assert_eq!(cookie(&[])?, None);
        Ok(())
    }

    /// The cookies are read before anything is known of who sent them, so reading them takes
    /// time in step with how many there are: comparing each with all those before it takes
    /// minutes here.
    #[test]
    fn many_cookies_are_read_in_step_with_how_many_there_are(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const COOKIES: usize = 200_000;
        let mut headers = HeaderMap::new();
        for value in ["first", "again"] {
            let pairs: Vec<String> = (0..COOKIES).map(|n| format!("{n:06}={value}")).collect();
            headers.append(
                http::header::COOKIE,
                HeaderValue::from_str(&pairs.join("; "))?,
            );
        }

        let started = std::time::Instant::now();
        let cookies = request_cookies(&headers);
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(20), "{took:?}");

        // Each name once, in the order sent, with the first value it was sent with.
        assert_eq!(cookies.len(), COOKIES);
        for (n, (name, value)) in cookies.iter().enumerate() {
            assert_eq!(
                (name.as_str(), value.as_str()),
                (&*format!("{n:06}"), "first")
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn the_access_token_is_read_as_node_reads_it() -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let jwt = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: U1.into(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;

        // The user-token cookie in a Cookie header of its own signs the person in.
        let split_cookies = request(&[
            ("cookie", HeaderValue::from_static("theme=dark")),
            (
                "cookie",
                HeaderValue::from_str(&format!("user-token={jwt}"))?,
            ),
        ]);
        let props = authenticate_request(&resolver, &split_cookies).await?;
        assert_eq!(props.user_id.as_deref(), Some(U1));

        // An empty cookie is no token: the Authorization header is read next.
        let empty_cookie = request(&[
            (
                "cookie",
                HeaderValue::from_static("user-token=; user-token=ignored"),
            ),
            (
                "authorization",
                HeaderValue::from_str(&format!("Bearer {jwt}"))?,
            ),
        ]);
        let props = authenticate_request(&resolver, &empty_cookie).await?;
        assert_eq!(props.user_id.as_deref(), Some(U1));

        // The token is everything after "Bearer ": a second space makes it one that does not
        // verify, not the same token.
        let two_spaces = request(&[(
            "authorization",
            HeaderValue::from_str(&format!("Bearer  {jwt}"))?,
        )]);
        assert_eq!(
            refusal(&resolver, &two_spaces).await?,
            (401, INVALID_ACCESS_TOKEN_MESSAGE.to_string())
        );
        assert_eq!(
            extract_user_access_token(&two_spaces.headers),
            Some(format!(" {jwt}"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn any_value_of_the_multi_tenant_header_asks_across_projects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let user = bearer(&resolver, U1, false)?;
        for value in ["true", "1", "false"] {
            let across = authenticate_request(
                &resolver,
                &request(&[
                    ("authorization", user.clone()),
                    (HEADER_MULTI_TENANT, HeaderValue::from_static(value)),
                ]),
            )
            .await?;
            assert!(across.is_multi_tenant_request, "{value}");
            assert!(across.tenant_access(P1).is_some(), "{value}");

            let with_project = request(&[
                (HEADER_MULTI_TENANT, HeaderValue::from_static(value)),
                (HEADER_TENANT_ID, HeaderValue::from_static(P1)),
            ]);
            assert_eq!(
                refusal(&resolver, &with_project).await?,
                (400, WITH_PROJECT_MESSAGE.to_string()),
                "{value}"
            );
        }
        let empty = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", user),
                (HEADER_MULTI_TENANT, HeaderValue::from_static("")),
            ]),
        )
        .await?;
        assert!(!empty.is_multi_tenant_request);
        assert!(empty.user_tenant_access_permission.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_request_an_api_key_puts_in_its_project_cannot_ask_across_projects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let with_project = Some(AuthRefusal::by_error_handler(DbError::BadData(
            WITH_PROJECT_MESSAGE.to_string(),
        )));

        // A project API key puts the request in its own project and leaves the header on it
        // (`ProjectMiddleware`): CommonAPI refuses the two together, whatever the header says.
        // The middleware alone lets the request through, in the key's project.
        for value in ["true", "false"] {
            let key_across = request(&[
                (HEADER_API_KEY, HeaderValue::from_static(K1)),
                (HEADER_MULTI_TENANT, HeaderValue::from_static(value)),
            ]);
            assert_eq!(
                resolve_caller(&resolver, &key_across).await.err(),
                with_project,
                "{value}"
            );
            let props = resolve_user_middleware(&resolver, &key_across)
                .await
                .ok()
                .ok_or("the middleware refused the key")?;
            assert_eq!(props.tenant_id.as_deref(), Some(P1), "{value}");
            assert!(!props.is_multi_tenant_request, "{value}");
        }
        // An empty header asks nothing.
        let empty = request(&[
            (HEADER_API_KEY, HeaderValue::from_static(K1)),
            (HEADER_MULTI_TENANT, HeaderValue::from_static("")),
        ]);
        let props = authenticate_request(&resolver, &empty).await?;
        assert_eq!(props.tenant_id.as_deref(), Some(P1));

        // The master API key puts the request in no project: it asks across projects.
        let master_across = request(&[
            (HEADER_API_KEY, HeaderValue::from_static(MK)),
            (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
        ]);
        let props = authenticate_request(&resolver, &master_across).await?;
        assert!(props.is_master_admin);
        assert!(props.is_multi_tenant_request);
        assert_eq!(props.tenant_id, None);

        // An MCP client's request is for its grant's project alone: `McpDelegationAuthorization`
        // drops the header, so the request asks nothing across projects and is let in.
        resolver.add_mcp_token(
            "mcp-across",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777777".into(),
                client_id: "claude".into(),
                client_name: "Claude Desktop".into(),
                user_id: U1.into(),
                project_id: P1.into(),
                can_write: true,
            },
        );
        let mcp_across = request(&[
            (
                HEADER_MCP_DELEGATION,
                HeaderValue::from_static("mcp-across"),
            ),
            (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
        ]);
        let props = authenticate_request(&resolver, &mcp_across).await?;
        assert_eq!(props.tenant_id.as_deref(), Some(P1));
        assert!(!props.is_multi_tenant_request);
        Ok(())
    }

    #[tokio::test]
    async fn a_credential_whose_project_cannot_be_found_is_refused(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let gone = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";

        // An MCP client of a project that cannot be found is refused even if stale permissions
        // remain cached for that project.
        resolver.set_user_tenant_permissions(
            U1,
            gone,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            vec![],
        );
        resolver.add_mcp_token(
            "mcp-of-gone-project",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777777".into(),
                client_id: "client".into(),
                client_name: "Client".into(),
                user_id: U1.into(),
                project_id: gone.into(),
                can_write: true,
            },
        );
        let mcp_err = authenticate_request(
            &resolver,
            &request(&[(
                HEADER_MCP_DELEGATION,
                HeaderValue::from_static("mcp-of-gone-project"),
            )]),
        )
        .await
        .err()
        .ok_or("MCP client of a gone project must be refused")?;
        assert_eq!(mcp_err.http_status(), 401);

        // An API key of a missing/deleted project is refused with 405 TenantNotFound.
        let key = "abababab-abab-4bab-8bab-abababababab";
        resolver.add_project_api_key(
            Uuid::parse_str(key)?,
            gone,
            "cdcdcdcd-cdcd-4dcd-8dcd-cdcdcdcdcdcd",
            "Key of a gone project",
            UserTenantAccessPermission::default(),
            true,
        );
        let api_err = authenticate_request(
            &resolver,
            &request(&[(HEADER_API_KEY, HeaderValue::from_static(key))]),
        )
        .await
        .err()
        .ok_or("API key of a gone project must be refused")?;
        assert_eq!(api_err.http_status(), 405);
        assert_eq!(api_err.to_string(), TENANT_NOT_FOUND_MESSAGE);

        // A live project without a plan still authenticates with `current_plan == None`.
        let planless = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        resolver.add_project(ProjectAuthState {
            project_id: planless.into(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_tenant_permissions(
            U1,
            planless,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            vec![],
        );
        resolver.add_mcp_token(
            "mcp-of-planless-project",
            McpDelegationClaims {
                grant_id: "77777777-7777-4777-8777-777777777778".into(),
                client_id: "client".into(),
                client_name: "Client".into(),
                user_id: U1.into(),
                project_id: planless.into(),
                can_write: true,
            },
        );
        let mcp = authenticate_request(
            &resolver,
            &request(&[(
                HEADER_MCP_DELEGATION,
                HeaderValue::from_static("mcp-of-planless-project"),
            )]),
        )
        .await?;
        assert_eq!(mcp.tenant_id.as_deref(), Some(planless));
        assert!(mcp.tenant_access(planless).is_some());
        assert_eq!(mcp.current_plan, None);

        let planless_key = "abababab-abab-4bab-8bab-abababababac";
        resolver.add_project_api_key(
            Uuid::parse_str(planless_key)?,
            planless,
            "cdcdcdcd-cdcd-4dcd-8dcd-cdcdcdcdcdce",
            "Key of a planless project",
            UserTenantAccessPermission::default(),
            true,
        );
        let api = authenticate_request(
            &resolver,
            &request(&[(HEADER_API_KEY, HeaderValue::from_static(planless_key))]),
        )
        .await?;
        assert_eq!(api.tenant_id.as_deref(), Some(planless));
        assert!(api.is_read_only_credential);
        assert_eq!(api.current_plan, None);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_across_projects_leaves_out_the_ones_it_may_not_open(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let gone = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
        let blocked = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let not_a_member = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        for (project_id, is_blocked) in [(blocked, true), (not_a_member, false)] {
            resolver.add_project(ProjectAuthState {
                project_id: project_id.into(),
                is_blocked,
                current_plan: None,
                is_subscription_unpaid: false,
                requires_sso: false,
            });
        }
        resolver.set_user_tenant_permissions(
            U1,
            blocked,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectMember")],
                is_sso_sign_in_awaited: false,
            },
            vec![],
        );
        resolver.set_user_global_permissions(
            U1,
            UserGlobalAccessPermission {
                project_ids: vec![
                    gone.into(),
                    blocked.into(),
                    not_a_member.into(),
                    P1.into(),
                    P2.into(),
                ],
                global_permissions: vec![],
            },
        );
        // P2 requires SSO, and this person signed in to it with SSO.
        resolver.mark_sso_satisfied(U1, P2);

        let across = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", bearer(&resolver, U1, false)?),
                (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
            ]),
        )
        .await?;
        let mut opened: Vec<&str> = across
            .user_tenant_access_permission
            .keys()
            .map(String::as_str)
            .collect();
        opened.sort_unstable();
        assert_eq!(opened, vec![P1, P2]);
        assert!(!across.tenant_access(P2).ok_or("p2")?.is_sso_sign_in_awaited);
        Ok(())
    }

    #[tokio::test]
    async fn sso_sign_in_awaited_project_answers_only_its_marker_columns_across_projects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        // Even though U1 is a ProjectOwner in P2, P2 requires SSO and U1 has not signed in to P2
        // with SSO yet.
        resolver.set_user_tenant_permissions(
            U1,
            P2,
            UserTenantAccessPermission {
                permissions: vec![
                    UserPermission::allow("ProjectOwner"),
                    UserPermission::allow("ProjectUser"),
                ],
                is_sso_sign_in_awaited: false,
            },
            vec![T1.into()],
        );

        let across = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", bearer(&resolver, U1, false)?),
                (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
            ]),
        )
        .await?;
        assert!(across.is_multi_tenant_request);
        let awaited = across.tenant_access(P2).ok_or("p2")?;
        assert_eq!(awaited, &sso_sign_in_awaited_access());
        assert!(awaited.is_sso_sign_in_awaited);
        assert_eq!(awaited.permissions.len(), 1);
        assert_eq!(awaited.permissions[0].permission, "UnAuthorizedSsoUser");
        assert!(awaited.permissions[0].label_ids.is_empty());
        assert!(!awaited.permissions[0].is_block_permission);
        assert_eq!(awaited.permissions[0].scope, None);
        assert_eq!(awaited.permissions[0].team_id, None);
        assert_eq!(awaited.permissions[0].team_name, None);

        let exec = Arc::new(InMemoryPgExecutor::new());
        let row_of = |v: Value| -> Result<Map<String, Value>, Box<dyn std::error::Error>> {
            Ok(v.as_object().ok_or("object")?.clone())
        };
        exec.seed_row(
            "Project",
            row_of(json!({
                "_id": P1,
                "name": "Active Project",
                "slug": "active-project",
                "requireSsoForLogin": false,
                "workflowRunsInLast30Days": 12
            }))?,
        );
        exec.seed_row(
            "Project",
            row_of(json!({
                "_id": P2,
                "name": "SSO Project",
                "slug": "sso-project",
                "requireSsoForLogin": true,
                "workflowRunsInLast30Days": 99
            }))?,
        );
        let inc1 = "77777777-7777-4777-8777-777777777771";
        let inc2 = "77777777-7777-4777-8777-777777777772";
        exec.seed_row(
            "Incident",
            row_of(json!({ "_id": inc1, "projectId": P1, "title": "Active incident" }))?,
        );
        exec.seed_row(
            "Incident",
            row_of(json!({ "_id": inc2, "projectId": P2, "title": "SSO incident" }))?,
        );
        let service = PgService::new(exec, PgServiceConfig::default());
        let project_table = find_table("Project").ok_or("Project table")?;
        let incident_table = find_table("Incident").ok_or("Incident table")?;

        // Reading only the columns named by UnAuthorizedSsoUser lists both P1 and P2, so the UI
        // can prompt the caller to sign in with P2's SSO.
        let sso_list_select = row_of(json!({
            "_id": true,
            "name": true,
            "slug": true,
            "requireSsoForLogin": true
        }))?;
        let listed = service
            .find_by(
                project_table,
                Map::new(),
                Some(&sso_list_select),
                None,
                0,
                10,
                &across,
                false,
            )
            .await?;
        let mut listed_ids: Vec<&str> = listed
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .collect();
        listed_ids.sort_unstable();
        assert_eq!(listed_ids, vec![P1, P2]);

        // Reading a column not granted to UnAuthorizedSsoUser (even one granted to ProjectUser)
        // must not return the SSO-awaited project.
        let restricted_select = row_of(json!({
            "_id": true,
            "workflowRunsInLast30Days": true
        }))?;
        let restricted = service
            .find_by(
                project_table,
                Map::new(),
                Some(&restricted_select),
                None,
                0,
                10,
                &across,
                false,
            )
            .await?;
        let restricted_ids: Vec<&str> = restricted
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .collect();
        assert_eq!(restricted_ids, vec![P1]);

        // Reading a non-Project table across projects skips the SSO-awaited project entirely.
        let incident_select = row_of(json!({ "_id": true, "title": true }))?;
        let incidents = service
            .find_by(
                incident_table,
                Map::new(),
                Some(&incident_select),
                None,
                0,
                10,
                &across,
                false,
            )
            .await?;
        let incident_ids: Vec<&str> = incidents
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .collect();
        assert_eq!(incident_ids, vec![inc1]);

        // Once SSO is satisfied for P2, the caller receives their full P2 permissions again.
        assert_eq!(
            resolver.sso_shown(U1, P1, &HeaderMap::new()).await?,
            SsoShown::NotAsked
        );
        assert_eq!(
            resolver.sso_shown(U1, P2, &HeaderMap::new()).await?,
            SsoShown::Awaited
        );
        assert!(resolver.is_sso_satisfied_by(U1, P1, None).await?);
        assert!(!resolver.is_sso_satisfied_by(U1, P2, None).await?);
        resolver.forget_current_plan(P1).await;

        resolver.mark_sso_satisfied(U1, P2);
        let shown = resolver.sso_shown(U1, P2, &HeaderMap::new()).await?;
        assert!(matches!(shown, SsoShown::Shown(_)));
        if let SsoShown::Shown(ev) = shown {
            assert!(resolver.is_sso_satisfied_by(U1, P2, Some(&ev)).await?);
        }
        let satisfied = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", bearer(&resolver, U1, false)?),
                (HEADER_MULTI_TENANT, HeaderValue::from_static("true")),
            ]),
        )
        .await?;
        assert!(
            !satisfied
                .tenant_access(P2)
                .ok_or("p2")?
                .is_sso_sign_in_awaited
        );
        let after_sso = service
            .find_by(
                project_table,
                Map::new(),
                Some(&restricted_select),
                None,
                0,
                10,
                &satisfied,
                false,
            )
            .await?;
        let mut after_sso_ids: Vec<&str> = after_sso
            .rows
            .iter()
            .filter_map(|row| row.get("_id").and_then(Value::as_str))
            .collect();
        after_sso_ids.sort_unstable();
        assert_eq!(after_sso_ids, vec![P1, P2]);
        Ok(())
    }

    /// Whoever signed in, and the project they or an API key work in, are active. An API key is
    /// no person, not even the Master API key; and neither is a visitor or a blocked person.
    /// A project API key already names its project, so a malformed `ProjectID` or `tenantid`
    /// header/query parameter (such as documentation placeholders or quoted UUIDs) is ignored,
    /// whereas a master API key or user session still refuses malformed tenant IDs.
    #[tokio::test]
    async fn project_api_key_ignores_malformed_project_or_tenant_id_while_master_and_session_refuse(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let quoted_p1 = format!("\"{P1}\"");

        // Project API key succeeds with malformed header/query tenant values.
        for (hdr, val) in [
            (HEADER_PROJECT_ID, "YOUR_PROJECT_ID"),
            (HEADER_PROJECT_ID, "{project-id}"),
            ("tenantid", "abc"),
            ("tenantid", quoted_p1.as_str()),
        ] {
            let props = authenticate_request(
                &resolver,
                &request(&[
                    (HEADER_API_KEY, HeaderValue::from_static(K1)),
                    (hdr, HeaderValue::from_str(val)?),
                ]),
            )
            .await?;
            assert_eq!(props.tenant_id.as_deref(), Some(P1), "{hdr}: {val}");
            assert!(!props.is_multi_tenant_request);
        }
        let mut with_query = request(&[(HEADER_API_KEY, HeaderValue::from_static(K1))]);
        with_query
            .query_params
            .insert("tenantid".into(), "abc".into());
        let props = authenticate_request(&resolver, &with_query).await?;
        assert_eq!(props.tenant_id.as_deref(), Some(P1));

        // Master API key still refuses a malformed tenant header with 400.
        let master_err = authenticate_request(
            &resolver,
            &request(&[
                (HEADER_API_KEY, HeaderValue::from_static(MK)),
                (
                    HEADER_PROJECT_ID,
                    HeaderValue::from_static("YOUR_PROJECT_ID"),
                ),
            ]),
        )
        .await
        .err()
        .ok_or("master API key with malformed projectid must be refused")?;
        assert_eq!(master_err.http_status(), 400);

        // User session still refuses a malformed tenant header with 400.
        let session_err = authenticate_request(
            &resolver,
            &request(&[
                ("authorization", bearer(&resolver, U1, false)?),
                ("tenantid", HeaderValue::from_static("abc")),
            ]),
        )
        .await
        .err()
        .ok_or("user session with malformed tenantid must be refused")?;
        assert_eq!(session_err.http_status(), 400);
        Ok(())
    }

    #[tokio::test]
    async fn a_request_says_who_and_which_project_is_active(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let resolver = setup_resolver()?;
        let connected = McpDelegationClaims {
            grant_id: "77777777-7777-4777-8777-777777777777".into(),
            client_id: "claude".into(),
            client_name: "Claude Desktop".into(),
            user_id: U1.into(),
            project_id: P1.into(),
            can_write: true,
        };
        resolver.add_mcp_token("connected", connected);
        let in_project = (HEADER_PROJECT_ID, HeaderValue::from_static(P1));
        let session = ("authorization", bearer(&resolver, U1, false)?);
        let key = |key| (HEADER_API_KEY, HeaderValue::from_static(key));
        let client = (HEADER_MCP_DELEGATION, HeaderValue::from_static("connected"));
        type Header = (&'static str, HeaderValue);
        let cases: [(&[Header], &[&str]); 6] = [
            (std::slice::from_ref(&session), &[U1]),
            (&[session.clone(), in_project.clone()], &[U1, P1]),
            (&[client], &[P1, U1]),
            (&[key(K1)], &[P1]),
            (&[key(MK), in_project.clone()], &[P1]),
            (std::slice::from_ref(&in_project), &[]),
        ];
        for (headers, active) in cases {
            authenticate_request(&resolver, &request(headers)).await?;
            assert_eq!(resolver.take_active(), active, "{headers:?}");
        }
        // A signed-in user who is not a member of P3 does not mark P3 active via tenantid,
        // while a master admin does.
        const P3: &str = "33333333-3333-4333-8333-444444444444";
        resolver.add_project(ProjectAuthState {
            project_id: P3.into(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let in_other = (HEADER_PROJECT_ID, HeaderValue::from_static(P3));
        authenticate_request(&resolver, &request(&[session.clone(), in_other.clone()])).await?;
        assert_eq!(resolver.take_active(), &[U1]);
        let admin_session = ("authorization", bearer(&resolver, U1, true)?);
        authenticate_request(&resolver, &request(&[admin_session, in_other])).await?;
        assert_eq!(resolver.take_active(), &[U1, P3]);
        // An MCP delegation token for a project the user is no longer a member of does not mark
        // that project active.
        resolver.add_mcp_token(
            "removed",
            McpDelegationClaims {
                grant_id: "88888888-8888-4888-8888-888888888888".into(),
                client_id: "claude".into(),
                client_name: "Claude Desktop".into(),
                user_id: U1.into(),
                project_id: P3.into(),
                can_write: true,
            },
        );
        let removed_client = (HEADER_MCP_DELEGATION, HeaderValue::from_static("removed"));
        let removed_err = authenticate_request(&resolver, &request(&[removed_client])).await;
        assert!(removed_err.is_err());
        assert!(resolver.take_active().is_empty());

        resolver.block_user(U1);
        let refused = authenticate_request(&resolver, &request(&[session, in_project])).await;
        assert!(refused.is_err());
        assert!(resolver.take_active().is_empty());
        Ok(())
    }

    /// A missing or deleted project must refuse both project API keys and MCP delegation tokens,
    /// even if stale tenant permissions remain cached for that project, and must not record the
    /// missing project as active.
    #[tokio::test]
    async fn missing_project_rejects_api_key_and_mcp_even_with_stale_permissions(
    ) -> Result<(), Box<dyn std::error::Error>> {
        const GONE_PROJECT: &str = "44444444-4444-4444-8444-444444444444";
        let resolver = setup_resolver()?;
        // Deliberately seed stale permissions for a project that does not exist in `projects`.
        resolver.set_user_tenant_permissions(
            U1,
            GONE_PROJECT,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec!["team-stale".to_string()],
        );
        resolver.add_mcp_token(
            "stale-mcp",
            McpDelegationClaims {
                grant_id: "99999999-9999-4999-8999-999999999999".into(),
                client_id: "claude".into(),
                client_name: "Claude Desktop".into(),
                user_id: U1.into(),
                project_id: GONE_PROJECT.into(),
                can_write: true,
            },
        );
        let mcp_err = authenticate_request(
            &resolver,
            &request(&[(HEADER_MCP_DELEGATION, HeaderValue::from_static("stale-mcp"))]),
        )
        .await
        .err()
        .ok_or("MCP token for missing project must be refused")?;
        assert_eq!(mcp_err.http_status(), 401);
        assert!(resolver.take_active().is_empty());

        let orphan_key = Uuid::new_v4();
        resolver.add_project_api_key(
            orphan_key,
            GONE_PROJECT,
            Uuid::new_v4().to_string(),
            "GoneProjectKey",
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            false,
        );
        let key_header = HeaderValue::from_str(&orphan_key.to_string())?;
        let key_err = authenticate_request(&resolver, &request(&[(HEADER_API_KEY, key_header)]))
            .await
            .err()
            .ok_or("API key for missing project must be refused")?;
        assert_eq!(key_err.http_status(), 405);
        assert_eq!(key_err.to_string(), TENANT_NOT_FOUND_MESSAGE);
        assert!(resolver.take_active().is_empty());
        Ok(())
    }
}
