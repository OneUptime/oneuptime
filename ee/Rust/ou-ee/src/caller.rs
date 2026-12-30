//! Who is calling an Enterprise route, derived as Node derives it.
//!
//! Node gives each `ee/Server` route its caller through a middleware:
//! `UserMiddleware.getUserMiddleware` (the session, project API key or MCP
//! delegation behind the request, and the project it names, as
//! `ProjectMiddleware.getProjectId` reads it),
//! `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware` (a signed-in
//! master admin) or `isAuthorizedMasterAdminOrMasterApiKeyMiddleware` (that, or
//! the master API key). ou-ee does the same through ou-base-api's
//! [`authenticate_request`] over an [`AuthResolver`], never from headers a
//! client writes.
//!
//! Every router constructor with a route that needs its caller takes an
//! [`EeAuth`] and installs the caller layer ([`with_callers`]). The layer
//! removes the identity headers ou-ee once trusted (`x-master-admin`,
//! `x-user-id`, `x-project-permissions`) and attaches a [`Caller`], which only
//! it can make. Handlers take `Extension<Caller>` and resolve it the way their
//! Node route does; a route served without the layer finds no `Caller`, and
//! axum refuses the request (500) before its handler runs.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

use axum::extract::{FromRequestParts, Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use ou_base_api::router::route_error_answer;
use ou_base_api::{
    authenticate_request, extract_user_access_token, AuthRequestInput, AuthResolver,
    ResolvedApiKey, HEADER_MCP_DELEGATION,
};
use ou_db_pg::{DbError, InteractionProps, UserTenantAccessPermission, UserType};
use ou_wire::pagination::is_valid_request_id;
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
use uuid::Uuid;

/// The headers ou-ee once read as its caller. Client-sent copies never reach a handler.
const RETIRED_IDENTITY_HEADERS: [&str; 3] =
    ["x-master-admin", "x-user-id", "x-project-permissions"];

/// The header a request presents an API key in (`ProjectMiddleware.getApiKey`).
const API_KEY_HEADER: &str = "apikey";

/// `MasterAdminAuthorization`: the request carries no session.
const ACCESS_TOKEN_REQUIRED: &str = "Unauthorized: Access token is required.";
/// `MasterAdminAuthorization`: the session could not be read, or has ended.
const INVALID_ACCESS_TOKEN: &str = "Unauthorized: Invalid or expired access token.";
/// `ExceptionMessages.UserBlocked`.
const USER_BLOCKED: &str = "Your account has been blocked. Please contact your administrator.";
/// `MasterAdminAuthorization`: signed in, but not as a master admin.
const ONLY_MASTER_ADMINS: &str = "Unauthorized: Only master admins can perform this action.";
/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`, which
/// `DatabaseCommonInteractionPropsUtil` shares.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// `CommonAPI.assertAuthenticatedProjectMember`: the request names no project.
const PROJECT_ID_REQUIRED: &str = "Project ID is required";
/// `CommonAPI`: the caller does not belong to the project the request names.
pub(crate) const NOT_YOUR_PROJECTS_DATA: &str =
    "You are not authorized to access this project's data.";

/// The field a middleware's refusal carries its text in (`Response.sendErrorResponse`).
const MESSAGE: &str = "message";
/// The field Node's `expressErrorHandler` answers a refusal a route throws in.
const ERROR: &str = "error";

/// What ou-ee needs to tell who is calling: the resolver behind Node's session,
/// API-key and project checks. Every router constructor with a route that
/// needs its caller takes one.
#[derive(Clone)]
pub struct EeAuth {
    resolver: Arc<dyn AuthResolver>,
}

impl EeAuth {
    /// Tells callers apart with `resolver`.
    pub fn new(resolver: Arc<dyn AuthResolver>) -> Self {
        Self { resolver }
    }
}

/// The resolver holds the secrets sessions are signed with: nothing of it is printed.
impl fmt::Debug for EeAuth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EeAuth").finish_non_exhaustive()
    }
}

/// Installs the caller layer on every route of `router`: called by each router
/// constructor, after its last route.
pub(crate) fn with_callers(router: Router, auth: EeAuth) -> Router {
    router.layer(middleware::from_fn_with_state(auth, attach_caller))
}

async fn attach_caller(State(auth): State<EeAuth>, request: Request, next: Next) -> Response {
    let (mut parts, body) = request.into_parts();
    for name in RETIRED_IDENTITY_HEADERS {
        parts.headers.remove(name);
    }
    let Path(path_params) = Path::<HashMap<String, String>>::from_request_parts(&mut parts, &())
        .await
        .unwrap_or(Path(HashMap::new()));
    let Query(query_params) =
        Query::<HashMap<String, String>>::try_from_uri(&parts.uri).unwrap_or(Query(HashMap::new()));
    let caller = Caller {
        auth,
        input: AuthRequestInput {
            path_params,
            query_params,
            headers: parts.headers.clone(),
            body: None,
        },
    };
    parts.extensions.insert(caller);
    next.run(Request::from_parts(parts, body)).await
}

/// The request's credentials, as the caller layer read them. Only the layer
/// makes one; a handler resolves it the way its Node route's middleware does.
#[derive(Clone)]
pub(crate) struct Caller {
    auth: EeAuth,
    input: AuthRequestInput,
}

/// The request's headers carry its session token or API key: nothing of them is printed.
impl fmt::Debug for Caller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Caller").finish_non_exhaustive()
    }
}

impl Caller {
    /// `UserMiddleware.getUserMiddleware`: the session, project API key or MCP
    /// delegation behind the request, and the project it names, refused as that
    /// middleware refuses. A request with no credentials is an anonymous session.
    pub(crate) async fn session(&self) -> Result<Session, Response> {
        let props = authenticate_request(self.auth.resolver.as_ref(), &self.input)
            .await
            .map_err(|err| self.refused(&err))?;
        Ok(Session::new(props))
    }

    /// The refusal of a request whose credentials do not do, or could not be checked.
    fn refused(&self, err: &DbError) -> Response {
        match err {
            DbError::Database(_) | DbError::DatabaseRefusal(_) => self.thrown_error(err),
            refused => refusal(MESSAGE, refused.http_status(), &refused.to_string()),
        }
    }

    /// [`thrown_error`], for this caller's request.
    pub(crate) fn thrown_error(&self, err: &DbError) -> Response {
        thrown_error(&self.input.headers, err)
    }

    /// The answer to a request that `failure` kept from its own, one that is the server's fault,
    /// such as a database that does not answer ([`thrown_error`]).
    pub(crate) fn failed(&self, failure: impl fmt::Display) -> Response {
        self.thrown_error(&DbError::Database(failure.to_string()))
    }

    /// The routes Node guards with `UserMiddleware.getUserMiddleware` followed by
    /// `UserMiddleware.requireUserAuthentication`: some credentials, refused as
    /// those middlewares refuse.
    pub(crate) async fn signed_in(&self) -> Result<Session, Response> {
        let session = self.session().await?;
        session.require_user_authentication()?;
        Ok(session)
    }

    /// `AccessTokenService.getDatabaseCommonInteractionPropsByUserAndProject`: what
    /// `user_id` holds in `project_id`, a project the request may not name, read as a
    /// request of theirs naming it would read it. `None` when they are no member of it.
    pub(crate) async fn user_in_project(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<Session>, DbError> {
        let resolver = self.auth.resolver.as_ref();
        let Some(access) = resolver
            .get_user_tenant_permissions(user_id, project_id)
            .await?
        else {
            return Ok(None);
        };
        let mut props = InteractionProps::for_user(user_id, Some(project_id));
        props.user_global_access_permission =
            Some(resolver.get_user_global_permissions(user_id).await?);
        props
            .user_tenant_access_permission
            .insert(project_id.to_ascii_lowercase(), access);
        Ok(Some(Session::new(props)))
    }

    /// `UserMiddleware.getPublicRouteUserMiddleware`'s `userAuthorization?.userId`: the
    /// person signed in, if anyone is. A public route never acts as its caller, so a
    /// session token it cannot use (one that does not verify, has expired or whose
    /// session ended, or a blocked person's) leaves nobody signed in rather than
    /// refusing the request; an MCP delegation token or an API key is answered as
    /// itself, as `getUserMiddleware` answers it.
    pub(crate) async fn public_route_user_id(&self) -> Result<Option<String>, Response> {
        match authenticate_request(self.auth.resolver.as_ref(), &self.input).await {
            Ok(props) => Ok(props.user_id),
            Err(err) if err.http_status() == 401 && self.presents_only_a_session() => Ok(None),
            Err(err) => Err(self.refused(&err)),
        }
    }

    /// Whether the request's only credential is a session: it carries no MCP
    /// delegation token and no API key, which `getUserMiddleware` reads first.
    fn presents_only_a_session(&self) -> bool {
        ![HEADER_MCP_DELEGATION, API_KEY_HEADER]
            .iter()
            .any(|name| self.input.headers.contains_key(*name))
    }

    /// `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware`: a signed-in
    /// master admin (`UserMiddleware.readRequestSession`), refused as Node refuses.
    /// Answers the master admin's `(user_id, session_id)`.
    pub(crate) async fn master_admin_with_session(
        &self,
    ) -> Result<(String, Option<String>), Response> {
        let Some(token) = extract_user_access_token(&self.input.headers) else {
            return Err(refusal(MESSAGE, 401, ACCESS_TOKEN_REQUIRED));
        };
        let session = self
            .auth
            .resolver
            .resolve_user_session(&token)
            .await
            .map_err(|err| unreadable_session(err.http_status(), &err.to_string()))?;
        let blocked = self.auth.resolver.is_user_blocked(&session.user_id).await;
        if let Some(refused) =
            blocked_refusal(blocked.as_ref().copied().map_err(ToString::to_string))
        {
            return Err(refused);
        }
        if !session.is_master_admin {
            return Err(refusal(MESSAGE, 422, ONLY_MASTER_ADMINS));
        }
        Ok((session.user_id, session.session_id))
    }

    /// `MasterAdminAuthorization.isAuthorizedMasterAdminMiddleware`: a signed-in
    /// master admin (`UserMiddleware.readRequestSession`), refused as Node refuses.
    /// Answers the master admin's user id.
    pub(crate) async fn master_admin(&self) -> Result<String, Response> {
        self.master_admin_with_session().await.map(|(uid, _)| uid)
    }

    /// The routes Node guards with `isAuthorizedMasterAdminMiddleware` followed by
    /// `UserMiddleware.getUserMiddleware`: a signed-in master admin, whose request
    /// the second middleware then reads as it reads any.
    pub(crate) async fn master_admin_session(&self) -> Result<Session, Response> {
        self.master_admin().await?;
        self.session().await
    }

    /// `MasterAdminAuthorization.isAuthorizedMasterAdminOrMasterApiKeyMiddleware`: the
    /// instance's master API key in `apikey`, else a signed-in master admin.
    pub(crate) async fn master_admin_or_master_api_key(&self) -> Result<(), Response> {
        if self.presents_the_master_api_key().await {
            return Ok(());
        }
        self.master_admin().await.map(drop)
    }

    /// `ProjectMiddleware.getApiKey` and `isMasterApiKey`: the request's `apikey` is
    /// a UUID, and the master API key. Node joins repeated `apikey` lines, which makes
    /// no UUID; and a key it cannot check is no key: it goes on to the session.
    async fn presents_the_master_api_key(&self) -> bool {
        let mut lines = self.input.headers.get_all(API_KEY_HEADER).iter();
        let (Some(line), None) = (lines.next(), lines.next()) else {
            return false;
        };
        let key = line.to_str().unwrap_or_default().trim();
        let Some(key) = Uuid::try_parse(key).ok().filter(|_| key.len() == 36) else {
            return false;
        };
        matches!(
            self.auth.resolver.resolve_api_key(key).await,
            Ok(Some(ResolvedApiKey::Master { .. }))
        )
    }
}

/// `readRequestSession` found a token it cannot use: `invalid` (the token or its
/// session), else the error it threw, sent as it is.
fn unreadable_session(status: u16, message: &str) -> Response {
    if status == 401 {
        return refusal(MESSAGE, 401, INVALID_ACCESS_TOKEN);
    }
    refusal(MESSAGE, status, message)
}

/// `readRequestSession` asks whether the session's person is blocked: a blocked
/// person is refused, and so is a request whose answer could not be read.
fn blocked_refusal(blocked: Result<bool, String>) -> Option<Response> {
    match blocked {
        Ok(false) => None,
        Ok(true) => Some(refusal(MESSAGE, 401, USER_BLOCKED)),
        Err(message) => Some(refusal(MESSAGE, 500, &message)),
    }
}

/// What `UserMiddleware.getUserMiddleware` leaves on a request it lets through:
/// the caller's props, and the project the request names (`tenantId`).
pub(crate) struct Session {
    props: InteractionProps,
    project_id: Option<String>,
}

impl Session {
    fn new(props: InteractionProps) -> Self {
        let project_id = props.normalized_tenant_id();
        Self { props, project_id }
    }

    /// The project the request names, if any.
    pub(crate) fn project_id(&self) -> Option<&str> {
        self.project_id.as_deref()
    }

    /// `userAuthorization?.userId`: the person behind the request; a project API key is nobody.
    pub(crate) fn user_id(&self) -> Option<&str> {
        self.props.user_id.as_deref()
    }

    /// `userAuthorization?.isMasterAdmin`: a master admin's session, or the master
    /// API key, which Node lets act as the instance's master admin
    /// (`ProjectMiddleware.isValidProjectIdAndApiKeyMiddleware`).
    pub(crate) fn is_master_admin(&self) -> bool {
        self.props.is_master_admin
    }

    /// `UserMiddleware.requireUserAuthentication`: anonymous requests are refused.
    pub(crate) fn require_user_authentication(&self) -> Result<(), Response> {
        if self.props.is_anonymous() {
            return Err(refusal(MESSAGE, 401, AUTHENTICATION_REQUIRED));
        }
        Ok(())
    }

    /// `CommonAPI.assertCredentialsPresent`, which a route throws: anonymous
    /// requests are refused.
    fn assert_credentials_present(&self) -> Result<(), Response> {
        if self.props.is_anonymous() {
            return Err(thrown(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED));
        }
        Ok(())
    }

    /// `CommonAPI.assertAuthenticatedUser`: a person, not an API key, refused with
    /// `not_a_user` otherwise.
    pub(crate) fn assert_authenticated_user(&self, not_a_user: &str) -> Result<(), Response> {
        self.assert_credentials_present()?;
        if self.props.user_id.is_none() {
            return Err(thrown(StatusCode::UNPROCESSABLE_ENTITY, not_a_user));
        }
        Ok(())
    }

    /// `CommonAPI.assertAuthenticatedProjectMember`: a person who belongs to the
    /// project the request names. Answers that project.
    pub(crate) fn assert_authenticated_project_member(&self) -> Result<&str, Response> {
        self.assert_in_project(self.props.user_id.is_some())
    }

    /// `CommonAPI.assertAuthenticatedProjectPrincipal`: a person who belongs to the
    /// project the request names, or that project's own API key. Answers that project.
    pub(crate) fn assert_authenticated_project_principal(&self) -> Result<&str, Response> {
        self.assert_in_project(
            self.props.user_id.is_some() || self.props.user_type == UserType::Api,
        )
    }

    /// The project the request names, for a `principal` (a person, or an API key
    /// where one is accepted) with access to it: refused as `CommonAPI` refuses.
    fn assert_in_project(&self, principal: bool) -> Result<&str, Response> {
        self.assert_credentials_present()?;
        let Some(project) = self.project_id.as_deref() else {
            return Err(thrown(StatusCode::BAD_REQUEST, PROJECT_ID_REQUIRED));
        };
        if !principal || self.project_access().is_none() {
            return Err(thrown(
                StatusCode::UNPROCESSABLE_ENTITY,
                NOT_YOUR_PROJECTS_DATA,
            ));
        }
        Ok(project)
    }

    /// The caller's props, for a check Node makes with them
    /// (`CommonAPI.getDatabaseCommonInteractionProps`).
    pub(crate) fn props(&self) -> &InteractionProps {
        &self.props
    }

    /// The caller's access to the request's project (`userTenantAccessPermission[tenantId]`).
    fn project_access(&self) -> Option<&UserTenantAccessPermission> {
        self.project_id
            .as_deref()
            .and_then(|project| self.props.tenant_access(project))
    }

    /// `CallerPermission.isProjectMember`: access to the request's project, not
    /// waiting on an SSO sign-in.
    pub(crate) fn is_project_member(&self) -> bool {
        self.project_access()
            .is_some_and(|access| !access.is_sso_sign_in_awaited)
    }

    /// `CallerPermission.holdsAnyOf`: one of `accepted` granted in the request's
    /// project, or globally unless an SSO sign-in is awaited there, and none of
    /// them blocked project-wide (a block with no labels).
    pub(crate) fn holds_any_of(&self, accepted: &[&str]) -> bool {
        let access = self.project_access();
        let rows = access.map_or(&[][..], |access| &access.permissions[..]);
        let is_accepted = |permission: &str| accepted.contains(&permission);
        if rows
            .iter()
            .any(|row| row.is_block_row() && !row.has_labels() && is_accepted(&row.permission))
        {
            return false;
        }
        let globals = match &self.props.user_global_access_permission {
            Some(global) if !access.is_some_and(|access| access.is_sso_sign_in_awaited) => {
                &global.global_permissions[..]
            }
            _ => &[],
        };
        rows.iter()
            .any(|row| row.is_allow_row() && is_accepted(&row.permission))
            || globals.iter().any(|permission| is_accepted(permission))
    }
}

/// A refusal a Node route throws (`next(err)`), as its `expressErrorHandler` answers
/// it: `status` and `{ "error": message }`. A middleware's refusal, sent with
/// `Response.sendErrorResponse`, says `message` instead.
pub(crate) fn thrown(status: StatusCode, message: &str) -> Response {
    refusal(ERROR, status.as_u16(), message)
}

/// An error a route throws, as Node's `expressErrorHandler` answers it: the reason in `error`, at
/// its status. Of a failure of the database the answer says only that the server ran into a
/// problem, with the request's reference: what failed is in the log, under that reference.
pub(crate) fn thrown_error(headers: &HeaderMap, err: &DbError) -> Response {
    let answer = route_error_answer(err, request_id_of(headers));
    let status = StatusCode::from_u16(answer.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(serde_json::Value::Object(answer.body))).into_response()
}

/// A refusal a Node middleware sends (`Response.sendErrorResponse`): `status` and
/// `{ "message": message }`.
pub(crate) fn sent(status: StatusCode, message: &str) -> Response {
    refusal(MESSAGE, status.as_u16(), message)
}

/// Node's answer to a failure that is none of OneUptime's exceptions - a raw
/// `StripeError`, a `SyntaxError` - (`sendUnexplainedError`): `500 {"error"}`
/// saying only that the server ran into a problem, with the request's
/// reference when its `X-Request-Id` is one OneUptime keeps.
pub(crate) fn unexplained(headers: &HeaderMap) -> Response {
    let code = ExceptionCode::ServerException;
    let request_id = request_id_of(headers);
    let answer = build_error_response(code, "", ErrorField::Error, None, request_id, None);
    let body = serde_json::Value::Object(answer.body);
    (StatusCode::INTERNAL_SERVER_ERROR, Json(body)).into_response()
}

/// The request's `X-Request-Id`, when it is one OneUptime keeps.
fn request_id_of(headers: &HeaderMap) -> Option<&str> {
    let request_id = headers.get("x-request-id")?.to_str().ok()?;
    is_valid_request_id(request_id).then_some(request_id)
}

/// Node's refusal: `status` and `{ <field>: message }`.
fn refusal(field: &'static str, status: u16, message: &str) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (status, Json(HashMap::from([(field, message)]))).into_response()
}

/// Who sent a request with `headers`, known to `resolver` or not: for the tests of this crate.
#[cfg(test)]
pub(crate) fn caller_with_headers(
    resolver: Arc<ou_base_api::InMemoryAuthResolver>,
    headers: HeaderMap,
) -> Caller {
    Caller {
        auth: EeAuth::new(resolver),
        input: AuthRequestInput {
            headers,
            ..AuthRequestInput::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use axum::Extension;
    use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission};
    use tower::ServiceExt;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn body_of(response: Response) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        Ok(serde_json::from_slice(&bytes)?)
    }

    /// A signed-in person in project `p` holding `rows` there and `global` everywhere.
    fn session(rows: Vec<UserPermission>, sso_awaited: bool, global: &[&str]) -> Session {
        let mut props = InteractionProps::for_user("u", Some("p"));
        props.user_tenant_access_permission.insert(
            "p".to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: sso_awaited,
            },
        );
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec!["p".to_string()],
            global_permissions: global.iter().map(ToString::to_string).collect(),
        });
        Session::new(props)
    }

    #[test]
    fn a_project_wide_block_outweighs_every_grant() {
        let blocked = session(
            vec![
                UserPermission::allow("BillingAdmin"),
                UserPermission::block("BillingAdmin"),
            ],
            false,
            &["BillingAdmin"],
        );
        assert!(!blocked.holds_any_of(&["BillingAdmin"]));
        // A block for some labels only leaves the project-wide grant standing.
        let labelled = session(
            vec![
                UserPermission::allow("BillingAdmin"),
                UserPermission::block("BillingAdmin").with_labels(["label-1"]),
            ],
            false,
            &[],
        );
        assert!(labelled.holds_any_of(&["BillingAdmin"]));
        assert!(!labelled.holds_any_of(&["ProjectOwner"]));
        // A block row grants nothing, and an allow row of another permission neither.
        let only_blocks = session(vec![UserPermission::block("BillingViewer")], false, &[]);
        assert!(!only_blocks.holds_any_of(&["BillingAdmin"]));
    }

    #[test]
    fn global_permissions_count_unless_an_sso_sign_in_is_awaited() {
        let member = session(Vec::new(), false, &["ProjectOwner"]);
        assert!(member.holds_any_of(&["ProjectOwner"]));
        assert!(member.is_project_member());
        let awaiting = session(Vec::new(), true, &["ProjectOwner"]);
        assert!(!awaiting.holds_any_of(&["ProjectOwner"]));
        assert!(!awaiting.is_project_member());
        // Someone with no global permissions read holds none.
        let mut props = InteractionProps::for_user("u", Some("p"));
        props
            .user_tenant_access_permission
            .insert("p".to_string(), UserTenantAccessPermission::default());
        assert!(!Session::new(props).holds_any_of(&["ProjectOwner"]));
    }

    #[tokio::test]
    async fn a_token_that_cannot_be_used_is_refused_as_invalid_or_expired() -> TestResult {
        let refused = unreadable_session(401, "the token's signature does not verify");
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            body_of(refused).await?,
            serde_json::json!({ "message": INVALID_ACCESS_TOKEN })
        );
        Ok(())
    }

    #[test]
    fn a_session_that_cannot_be_read_for_a_server_fault_is_refused_with_that_fault() {
        let refused = unreadable_session(500, "the session store is down");
        assert_eq!(refused.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let refused = blocked_refusal(Err("the user store is down".to_string()));
        assert_eq!(
            refused.map(|response| response.status()),
            Some(StatusCode::INTERNAL_SERVER_ERROR)
        );
    }

    #[tokio::test]
    async fn a_blocked_persons_answer_says_so() -> TestResult {
        let refused = blocked_refusal(Ok(true)).ok_or("a blocked person is refused")?;
        assert_eq!(refused.status(), StatusCode::UNAUTHORIZED);
        assert_eq!(
            body_of(refused).await?,
            serde_json::json!({ "message": USER_BLOCKED })
        );
        Ok(())
    }

    #[test]
    fn nothing_of_the_resolver_or_the_request_is_printed() {
        let resolver = Arc::new(InMemoryAuthResolver::new("debug-printed-secret"));
        let auth = EeAuth::new(resolver);
        let mut headers = axum::http::HeaderMap::new();
        headers.insert(
            "authorization",
            axum::http::HeaderValue::from_static("Bearer debug-printed-token"),
        );
        let caller = Caller {
            auth: auth.clone(),
            input: AuthRequestInput {
                headers,
                ..AuthRequestInput::default()
            },
        };
        let printed = format!("{auth:?} {caller:?}");
        assert_eq!(printed, "EeAuth { .. } Caller { .. }");
    }

    async fn whoami(Extension(caller): Extension<Caller>) -> Response {
        let admin = caller.master_admin().await;
        admin
            .map(|user_id| format!("master admin {user_id}"))
            .into_response()
    }

    #[tokio::test]
    async fn a_route_without_the_caller_layer_refuses_before_its_handler_runs() -> TestResult {
        let resolver = Arc::new(InMemoryAuthResolver::new("layer-secret"));
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: "admin-1".to_string(),
            session_id: None,
            is_master_admin: true,
            exp: None,
        })?;
        let request = || {
            Request::builder()
                .uri("/whoami")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::empty())
        };
        let bare = Router::new().route("/whoami", get(whoami));
        let response = bare.oneshot(request()?).await?;
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);

        let layered = with_callers(
            Router::new().route("/whoami", get(whoami)),
            EeAuth::new(resolver),
        );
        let response = layered.oneshot(request()?).await?;
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX).await?;
        assert_eq!(&bytes[..], b"master admin admin-1");
        Ok(())
    }

    /// While the store of the sessions does not answer, nobody can say who is calling: the
    /// request is refused as the server's own problem, without the store's words.
    #[tokio::test]
    async fn a_session_store_that_is_down_is_told_without_its_words() -> TestResult {
        let resolver = Arc::new(InMemoryAuthResolver::new("down-secret"));
        resolver.fail_session_lookups(Some("no connection to sessions.example.com".to_string()));
        let mut headers = HeaderMap::new();
        for (name, value) in [
            ("authorization", "Bearer any-token"),
            ("x-request-id", "0123abcd-of-this-request"),
        ] {
            headers.insert(name, axum::http::HeaderValue::from_static(value));
        }
        let caller = caller_with_headers(resolver, headers);
        for answer in [
            caller.session().await.map(drop),
            caller.public_route_user_id().await.map(drop),
        ] {
            let refused = answer.err().ok_or("nobody is let in")?;
            assert_eq!(refused.status(), StatusCode::INTERNAL_SERVER_ERROR);
            let body = body_of(refused).await?;
            assert_eq!(body["reference"], "0123abcd", "{body}");
            assert!(!body.to_string().contains("sessions.example.com"), "{body}");
        }
        Ok(())
    }

    #[tokio::test]
    async fn public_route_user_id_ignores_bad_session_but_refuses_bad_api_key() -> TestResult {
        let resolver = Arc::new(InMemoryAuthResolver::new("pub-secret"));

        // Valid bearer token returns the signed-in user id.
        let valid_token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: "pub-user-1".to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let mut ok_headers = HeaderMap::new();
        ok_headers.insert(
            "authorization",
            axum::http::HeaderValue::from_str(&format!("Bearer {valid_token}"))?,
        );
        assert_eq!(
            caller_with_headers(resolver.clone(), ok_headers)
                .public_route_user_id()
                .await
                .ok(),
            Some(Some("pub-user-1".to_string()))
        );

        // Invalid bearer token without API key or MCP header falls back to None.
        let mut bad_session_headers = HeaderMap::new();
        bad_session_headers.insert(
            "authorization",
            axum::http::HeaderValue::from_static("Bearer not-a-valid-jwt"),
        );
        let caller = caller_with_headers(resolver.clone(), bad_session_headers);
        assert_eq!(caller.public_route_user_id().await.ok(), Some(None));

        // Invalid API key is refused instead of treated as anonymous.
        let mut bad_api_key_headers = HeaderMap::new();
        bad_api_key_headers.insert(
            API_KEY_HEADER,
            axum::http::HeaderValue::from_static("00000000-0000-0000-0000-000000000099"),
        );
        let caller = caller_with_headers(resolver, bad_api_key_headers);
        let err = caller
            .public_route_user_id()
            .await
            .err()
            .ok_or("expected bad api key refusal")?;
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        Ok(())
    }

    #[tokio::test]
    async fn master_admin_and_master_api_key_edge_branches() -> TestResult {
        let resolver = Arc::new(InMemoryAuthResolver::new("master-secret"));
        let non_admin_token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: "regular-user".to_string(),
            session_id: None,
            is_master_admin: false,
            exp: None,
        })?;
        let admin_token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: "real-admin".to_string(),
            session_id: None,
            is_master_admin: true,
            exp: None,
        })?;
        let blocked_token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: "blocked-admin".to_string(),
            session_id: None,
            is_master_admin: true,
            exp: None,
        })?;
        resolver.block_user("blocked-admin");

        // Missing token -> 401 ACCESS_TOKEN_REQUIRED.
        let err = caller_with_headers(resolver.clone(), HeaderMap::new())
            .master_admin()
            .await
            .err()
            .ok_or("expected missing token refusal")?;
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);

        // Non-master admin -> 422 ONLY_MASTER_ADMINS.
        let mut regular_headers = HeaderMap::new();
        regular_headers.insert(
            "authorization",
            axum::http::HeaderValue::from_str(&format!("Bearer {non_admin_token}"))?,
        );
        let err = caller_with_headers(resolver.clone(), regular_headers)
            .master_admin()
            .await
            .err()
            .ok_or("expected non-admin refusal")?;
        assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);

        // Valid master admin without apikey header succeeds through master_admin_or_master_api_key.
        let mut admin_headers = HeaderMap::new();
        admin_headers.insert(
            "authorization",
            axum::http::HeaderValue::from_str(&format!("Bearer {admin_token}"))?,
        );
        assert!(caller_with_headers(resolver.clone(), admin_headers)
            .master_admin_or_master_api_key()
            .await
            .is_ok());

        // Unreadable token -> 401 INVALID_ACCESS_TOKEN.
        let mut bad_headers = HeaderMap::new();
        bad_headers.insert(
            "authorization",
            axum::http::HeaderValue::from_static("Bearer corrupt.jwt.here"),
        );
        let err = caller_with_headers(resolver.clone(), bad_headers)
            .master_admin()
            .await
            .err()
            .ok_or("expected unreadable session error")?;
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);

        // Blocked master admin -> 401 USER_BLOCKED.
        let mut blocked_headers = HeaderMap::new();
        blocked_headers.insert(
            "authorization",
            axum::http::HeaderValue::from_str(&format!("Bearer {blocked_token}"))?,
        );
        let err = caller_with_headers(resolver.clone(), blocked_headers)
            .master_admin()
            .await
            .err()
            .ok_or("expected blocked refusal")?;
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);

        // Malformed master API key falls through to master_admin (which fails with 401).
        let mut bad_key_headers = HeaderMap::new();
        bad_key_headers.insert(
            API_KEY_HEADER,
            axum::http::HeaderValue::from_static("not-a-uuid"),
        );
        let err = caller_with_headers(resolver.clone(), bad_key_headers)
            .master_admin_or_master_api_key()
            .await
            .err()
            .ok_or("expected malformed key fallback refusal")?;
        assert_eq!(err.status(), StatusCode::UNAUTHORIZED);

        // Valid master API key succeeds immediately.
        let master_key = Uuid::new_v4();
        resolver.set_master_api_key(master_key, Some("master-1".to_string()));
        let mut ok_key_headers = HeaderMap::new();
        ok_key_headers.insert(
            API_KEY_HEADER,
            axum::http::HeaderValue::from_str(&master_key.to_string())?,
        );
        assert!(caller_with_headers(resolver, ok_key_headers)
            .master_admin_or_master_api_key()
            .await
            .is_ok());
        Ok(())
    }

    #[tokio::test]
    async fn session_assert_in_project_and_unexplained_request_id() -> TestResult {
        // Signed-in user with no project_id -> 400 PROJECT_ID_REQUIRED.
        let no_project = Session::new(InteractionProps::for_user("u1", None::<String>));
        let err = no_project
            .assert_authenticated_project_principal()
            .err()
            .ok_or("expected missing project refusal")?;
        assert_eq!(err.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            body_of(err).await?,
            serde_json::json!({ "error": PROJECT_ID_REQUIRED })
        );

        // Signed-in user naming a project without tenant access -> 422 NOT_YOUR_PROJECTS_DATA.
        let outsider = Session::new(InteractionProps::for_user("u1", Some("p-other")));
        let err = outsider
            .assert_authenticated_project_principal()
            .err()
            .ok_or("expected outsider refusal")?;
        assert_eq!(err.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert_eq!(
            body_of(err).await?,
            serde_json::json!({ "error": NOT_YOUR_PROJECTS_DATA })
        );

        // Valid member succeeds and returns the project id.
        let member = session(Vec::new(), false, &[]);
        assert_eq!(
            member.assert_authenticated_project_principal().ok(),
            Some("p")
        );

        // unexplained carries a valid X-Request-Id reference when present.
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-request-id",
            axum::http::HeaderValue::from_static("12345678-aaaa-bbbb-cccc-ddddeeeeffff"),
        );
        let resp = unexplained(&headers);
        assert_eq!(resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let json = body_of(resp).await?;
        assert_eq!(json["reference"], serde_json::json!("12345678"));
        assert!(json["error"]
            .as_str()
            .is_some_and(|msg| msg.contains("12345678")));
        Ok(())
    }
}
