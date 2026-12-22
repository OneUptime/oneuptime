//! The consent screen's calls (`ConsentEndpoint.ts`): what the page at `/accounts/mcp-authorize`
//! asks, and the one place a grant can come from.
//!
//! - `details`: what is being asked for, by whom, and which of the member's projects it can be
//!   granted in;
//! - `approve`: record the grant and hand back where to send the browser;
//! - `deny`: hand back where to send the browser instead.
//!
//! A person, signed in, from OneUptime's own page: the session is read as every route reads it
//! (`UserMiddleware`, here [`resolve_user_middleware`]), an API key and a connected MCP client
//! are refused, and a request from another origin is refused. Everything the page shows is
//! decided again on approval. The calls answer in the API's envelope (`{ "message" }` on error),
//! which the page's API client shows, and whose `401` starts a sign-in; an API key the middleware
//! cannot use is refused by the express error handler (`{ "error" }`), as every route's is.

use crate::authorization::{
    error_redirect, redirect_display_target, success_redirect, url_host,
    McpOAuthAuthorizationRequest, McpOAuthClientKind,
};
use crate::oauth::{is_loopback_redirect_uri, McpOAuthScope, RateLimitRefusal};
use crate::server::McpState;
use async_trait::async_trait;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use http::{header, HeaderMap, HeaderValue, StatusCode};
use ou_base_api::router::{middleware_error_answer, route_error_answer};
use ou_base_api::{
    extract_user_access_token, render_rows_as_csv, resolve_user_middleware, AuthRefusal,
    AuthRequestInput, AuthResolver, RefusedBy, SsoEvidence, SsoShown,
};
use ou_db_pg::{InteractionProps, PlanType, UserType};
use ou_security::SameOriginRequest;
use ou_wire::{build_error_response, ErrorField, ExceptionCode};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::RwLock;
use serde_json::{json, Map, Value};
use std::cmp::Ordering;
use std::collections::HashMap;
use url::Url;

/// What a consent call is told when OAuth is off on the instance.
const OAUTH_OFF_MESSAGE: &str =
    "Signing in to the MCP server with OAuth is turned off on this OneUptime instance.";

/// What a consent call from another origin is told.
const FOREIGN_PAGE_MESSAGE: &str = "This request must come from the OneUptime consent page.";

/// What a consent call without a signed-in person is told: the `401` that starts a sign-in.
const SIGN_IN_MESSAGE: &str = "Sign in to OneUptime to continue connecting your MCP client.";

/// What a consent call made with an API key or a connected client's credential is told.
const ONLY_A_PERSON_MESSAGE: &str = "Only a signed-in person can connect an MCP client.";

/// What a consent call with no usable ticket is told (`EXPIRED_REQUEST_MESSAGE`).
const EXPIRED_REQUEST_MESSAGE: &str =
    "This authorization request has expired. Go back to your MCP client and start connecting again.";

/// What a consent call that failed for a reason nobody chose the words of is told: its own
/// message could describe the inside of the server.
const FAILED_MESSAGE: &str = "Something went wrong on our side. Please try again in a few minutes.";

/// What a rate-limited consent call is told when no counter could be reached
/// (`rejectAsApiError`).
const TRY_AGAIN_LATER_MESSAGE: &str = "Please try again in a few minutes.";

/// The names of projects (`ProjectService.findBy` with `name` selected, as the consent screen
/// lists a member's projects).
#[async_trait]
pub trait ProjectDirectory: Send + Sync + std::fmt::Debug {
    /// Each of `project_ids` that is a project, with its name (empty when it has none).
    async fn project_names(&self, project_ids: &[String]) -> Result<Vec<(String, String)>, String>;
}

/// An in-memory [`ProjectDirectory`] for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryProjectDirectory {
    names: RwLock<HashMap<String, String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryProjectDirectory {
    /// An empty directory: no project is found.
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `project_id`'s name.
    pub fn insert(&self, project_id: impl Into<String>, name: impl Into<String>) {
        self.names.write().insert(project_id.into(), name.into());
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ProjectDirectory for InMemoryProjectDirectory {
    async fn project_names(&self, project_ids: &[String]) -> Result<Vec<(String, String)>, String> {
        let names = self.names.read();
        Ok(project_ids
            .iter()
            .filter_map(|id| names.get(id).map(|name| (id.clone(), name.clone())))
            .collect())
    }
}

/// Which consent call is answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ConsentCall {
    Details,
    Approve,
    Deny,
}

/// How a consent call failed (`ConsentEndpoint.respond`): with words the endpoint chose, sent as
/// they are, or for a reason nobody chose the words of.
#[derive(Debug, PartialEq, Eq)]
enum ConsentError {
    Said(ExceptionCode, &'static str),
    Fault,
}

fn said(code: ExceptionCode, message: &'static str) -> ConsentError {
    ConsentError::Said(code, message)
}

/// Why a project cannot be chosen (`ConsentProjectRefusal`), sent to the page as a code it words
/// in the member's language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProjectRefusal {
    /// The project's plan does not include connecting MCP clients.
    Plan,
    /// The project requires SSO and this browser session has not completed it.
    Sso,
    /// A team the member is in blocks connecting MCP clients.
    Blocked,
    /// A master admin blocked the project itself.
    ProjectBlocked,
    NotAMember,
}

impl ProjectRefusal {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Plan => "plan",
            Self::Sso => "sso",
            Self::Blocked => "blocked",
            Self::ProjectBlocked => "project-blocked",
            Self::NotAMember => "not-a-member",
        }
    }

    /// The refusal of an approval in this project (`toException`).
    fn to_error(self) -> ConsentError {
        match self {
            Self::Plan => said(
                ExceptionCode::PaymentRequiredException,
                "This project's plan does not include connecting MCP clients. Upgrade the project, or use a different project.",
            ),
            Self::Sso => said(
                ExceptionCode::NotAuthorizedException,
                "This project requires single sign-on. Sign in to it with SSO in this browser, then connect your MCP client again.",
            ),
            Self::Blocked => said(
                ExceptionCode::NotAuthorizedException,
                "Your Project Admin does not allow you to connect MCP clients to this project.",
            ),
            Self::ProjectBlocked | Self::NotAMember => said(
                ExceptionCode::NotAuthorizedException,
                "You are not a member of this project.",
            ),
        }
    }
}

/// The signed-in person making a consent call (`ConsentSession`).
struct ConsentSession<'a> {
    user_id: String,
    email: String,
    name: String,
    /// What the session was resolved with, asked again about each project.
    resolver: &'a dyn AuthResolver,
    props: InteractionProps,
}

/// Answers a consent call that the App's body parser and the rate limit have let through:
/// `UserMiddleware`, which refuses a credential it cannot use in its own words, and then the
/// endpoint, whose every answer is `no-store` (`ConsentEndpoint.respond`).
pub(crate) async fn answer(
    state: &McpState,
    call: ConsentCall,
    headers: &HeaderMap,
    query_params: HashMap<String, String>,
    body: &Value,
    request_id: &str,
) -> Response {
    let as_csv = query_params
        .get("output-type")
        .is_some_and(|output| output == "csv");
    let mut signed_in = None;
    if let Some(resolver) = state.consent_auth.as_deref() {
        let input = AuthRequestInput {
            path_params: HashMap::new(),
            query_params,
            headers: headers.clone(),
            body: body.as_object().cloned(),
        };
        match resolve_user_middleware(resolver, &input).await {
            Ok(props) => signed_in = Some((resolver, props)),
            Err(refusal) => return refusal_response(&refusal, request_id),
        }
    }
    let answered = match require_session(state, headers, signed_in) {
        Ok(session) => respond(state, call, body, &session, headers).await,
        Err(refusal) => Err(refusal),
    };
    let mut resp = match answered {
        Ok(answer) if as_csv => csv_response(&answer),
        Ok(answer) => json_response(StatusCode::OK, answer),
        Err(ConsentError::Said(code, message)) => api_error(code, message, request_id),
        Err(ConsentError::Fault) => {
            api_error(ExceptionCode::ServerException, FAILED_MESSAGE, request_id)
        }
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// The endpoint's own work, once a person is known to be asking.
async fn respond(
    state: &McpState,
    call: ConsentCall,
    body: &Value,
    session: &ConsentSession<'_>,
    headers: &HeaderMap,
) -> Result<Value, ConsentError> {
    let request = require_request(state, body)?;
    let config = &state.oauth.config;
    let redirect_url = match call {
        ConsentCall::Details => return details(state, session, headers, &request).await,
        ConsentCall::Approve => {
            let code = approve(state, session, headers, &request, body).await?;
            success_redirect(config, &request, &code)
        }
        ConsentCall::Deny => error_redirect(
            config,
            &request.redirect_uri,
            request.state.as_deref(),
            "access_denied",
            "The request was denied.",
        ),
    };
    // The ticket's redirect URI was checked before it was signed, so it parses; a ticket whose
    // address does not is a fault, as Node's `new URL` throwing is.
    let redirect_url = redirect_url.ok_or(ConsentError::Fault)?;
    Ok(json!({ "redirectUrl": redirect_url }))
}

/// The signed-in person making this request (`requireSession`): OAuth has to be on, the request
/// has to come from this instance's own page, and the caller has to be a person signed in to a
/// browser session - not an API key, and not a connected client, which must never approve a
/// second client, or a wider grant, for itself.
fn require_session<'a>(
    state: &McpState,
    headers: &HeaderMap,
    signed_in: Option<(&'a dyn AuthResolver, InteractionProps)>,
) -> Result<ConsentSession<'a>, ConsentError> {
    let config = &state.oauth.config;
    if config.disabled {
        return Err(said(ExceptionCode::BadDataException, OAUTH_OFF_MESSAGE));
    }
    let instance_origin = SameOriginRequest::instance_origin(&config.protocol, &config.host);
    if SameOriginRequest::is_foreign_page_request(headers, instance_origin.as_deref()) {
        return Err(said(
            ExceptionCode::ForbiddenException,
            FOREIGN_PAGE_MESSAGE,
        ));
    }
    let person = signed_in.filter(|(_, props)| {
        props.user_id.is_some() && matches!(props.user_type, UserType::User | UserType::MasterAdmin)
    });
    let Some((resolver, props)) = person else {
        return Err(said(
            ExceptionCode::NotAuthenticatedException,
            SIGN_IN_MESSAGE,
        ));
    };
    if props.api_key_id.is_some()
        || props.api_key_name.is_some()
        || props.mcp_oauth_grant_id.is_some()
    {
        return Err(said(
            ExceptionCode::NotAuthorizedException,
            ONLY_A_PERSON_MESSAGE,
        ));
    }
    let (email, name) = session_labels(headers);
    Ok(ConsentSession {
        user_id: props.user_id.clone().unwrap_or_default(),
        email,
        name,
        resolver,
        props,
    })
}

/// The address and name the member's session carries (`userAuthorization.email` and `.name`):
/// the claims of the access token the session was just resolved with. ou-base-api's
/// `UserSessionClaims` does not carry them, so they are read from that token here.
fn session_labels(headers: &HeaderMap) -> (String, String) {
    let claims = extract_user_access_token(headers)
        .and_then(|token| {
            let payload = token.split('.').nth(1)?;
            URL_SAFE_NO_PAD.decode(payload).ok()
        })
        .and_then(|payload| serde_json::from_slice::<Map<String, Value>>(&payload).ok())
        .unwrap_or_default();
    let label = |name: &str| {
        claims
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    (label("email"), label("name"))
}

/// The authorization request the body's ticket describes (`requireRequest`).
fn require_request(
    state: &McpState,
    body: &Value,
) -> Result<McpOAuthAuthorizationRequest, ConsentError> {
    let signing_key = &state.oauth.config.token_signing_key;
    body.get("request")
        .and_then(Value::as_str)
        .and_then(|ticket| {
            McpOAuthAuthorizationRequest::from_ticket(ticket, signing_key, Utc::now())
        })
        .ok_or_else(|| said(ExceptionCode::BadDataException, EXPIRED_REQUEST_MESSAGE))
}

/// What is being asked for, by whom, and in which of the member's projects it can be granted
/// (`ConsentEndpoint.details`).
async fn details(
    state: &McpState,
    session: &ConsentSession<'_>,
    headers: &HeaderMap,
    request: &McpOAuthAuthorizationRequest,
) -> Result<Value, ConsentError> {
    // For a client named by its metadata document, the host that document is served from: the
    // one part of its identity the client did not simply assert.
    let verified_host = match request.client_kind {
        McpOAuthClientKind::MetadataDocument => {
            let document = Url::parse(&request.client_id).map_err(|_| ConsentError::Fault)?;
            Value::from(url_host(&document))
        }
        McpOAuthClientKind::Registered => Value::Null,
    };
    // The most the client asked for; the member may choose less.
    let requested_access = if McpOAuthScope::grants_write(&request.scopes) {
        "write"
    } else {
        "read"
    };
    Ok(json!({
        "client": {
            "name": request.client_name,
            "verifiedHost": verified_host,
            "uri": request.client_uri,
            "redirectTarget": redirect_display_target(&request.redirect_uri),
            "isLoopbackRedirect": is_loopback_redirect_uri(&request.redirect_uri),
        },
        "requestedAccess": requested_access,
        "user": { "email": session.email, "name": session.name },
        "projects": list_projects(state, session, headers).await?,
    }))
}

/// Every project the member belongs to, each marked with whether a client can be connected to it
/// now and, if not, why (`listProjects`). Ineligible projects are listed rather than hidden: a
/// member who sees why can do something about it.
async fn list_projects(
    state: &McpState,
    session: &ConsentSession<'_>,
    headers: &HeaderMap,
) -> Result<Vec<Value>, ConsentError> {
    let project_ids = session
        .props
        .user_global_access_permission
        .as_ref()
        .map(|global| global.project_ids.clone())
        .unwrap_or_default();
    if project_ids.is_empty() {
        return Ok(Vec::new());
    }
    let projects = match &state.project_directory {
        Some(directory) => directory
            .project_names(&project_ids)
            .await
            .map_err(|_| ConsentError::Fault)?,
        None => Vec::new(),
    };
    let mut listed = Vec::new();
    for (id, name) in projects {
        let refusal = project_eligibility(state, session, headers, &id)
            .await?
            .err();
        listed.push(json!({
            "id": id,
            "name": name,
            "isEligible": refusal.is_none(),
            "refusal": refusal.map(ProjectRefusal::as_str),
        }));
    }
    listed.sort_by(|a, b| locale_order(name_of(a), name_of(b)));
    Ok(listed)
}

fn name_of(project: &Value) -> &str {
    project["name"].as_str().unwrap_or_default()
}

/// The ASCII spaces, punctuation and symbols, in the order ICU's root collation sorts them: all of
/// them before the digits, which come before the letters.
const ASCII_VARIABLE_ORDER: &[u8] = b"\t\n\x0b\x0c\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// `a.localeCompare(b)` for project names, as ICU's root collation orders ASCII ones: spaces,
/// punctuation and symbols in its order, then digits, then letters, case aside; where that ties,
/// a lower case letter before an upper case one, from the left. Characters beyond ASCII come
/// after the ASCII ones of their kind, by code point - a letter by its lower case - where ICU
/// would sort an accented letter beside its base letter.
fn locale_order(a: &str, b: &str) -> Ordering {
    fn primary(c: char) -> (u8, u32) {
        let variable = u8::try_from(c)
            .ok()
            .and_then(|byte| ASCII_VARIABLE_ORDER.iter().position(|&o| o == byte));
        match variable {
            Some(rank) => (0, rank as u32),
            None if c.is_alphabetic() => (3, c.to_lowercase().next().unwrap_or(c) as u32),
            None if c.is_numeric() => (2, c as u32),
            None => (1, c as u32),
        }
    }
    let case = |text: &str| text.chars().map(char::is_uppercase).collect::<Vec<_>>();
    a.chars()
        .map(primary)
        .cmp(b.chars().map(primary))
        .then_with(|| case(a).cmp(&case(b)))
}

/// Whether this member, in this browser session, may connect a client to this project, and if
/// not why (`getProjectEligibility`): with the SSO sign-in that lets them in, where the project
/// asks for one, to be copied onto the grant.
///
/// The standing every later use of the grant is held to (`McpOAuthGrantAccess.getProjectRefusal`:
/// membership, the project's own block, a block on `AuthorizeMcpClient`), then the two that only
/// make sense now: the plan, which gates creating a grant, and SSO, read from this browser
/// session rather than from a copy.
async fn project_eligibility(
    state: &McpState,
    session: &ConsentSession<'_>,
    headers: &HeaderMap,
    project_id: &str,
) -> Result<Result<Option<SsoEvidence>, ProjectRefusal>, ConsentError> {
    let standing = state
        .oauth
        .live_access
        .check_live_access(&session.user_id, project_id, None)
        .await
        .map_err(|_| ConsentError::Fault)?;
    let refusal = match standing {
        Some(access) if !access.is_project_member => Some(ProjectRefusal::NotAMember),
        Some(access) if !access.project_active => Some(ProjectRefusal::ProjectBlocked),
        Some(access) if !access.has_authorize_mcp_permission => Some(ProjectRefusal::Blocked),
        Some(_) => None,
        None => Some(ProjectRefusal::NotAMember),
    };
    if let Some(refusal) = refusal {
        return Ok(Err(refusal));
    }
    // `isPlanSufficient`: the grant's own plan gate (`@TableBillingAccessControl`, create:
    // Growth), asked by hand via `get_current_plan`. A project whose plan cannot be read
    // (missing or unrecognized plan ID when billing is on) has not got this one; where billing
    // is off (`Ok(None)`), everything passes unless the fallback resolver marks a project's plan
    // insufficient or unpaid.
    let plan_suffices = match session.resolver.get_current_plan(project_id).await {
        Ok(Some(plan)) => !plan.is_subscription_unpaid && plan.plan.satisfies(PlanType::Growth),
        Ok(None) => match session.resolver.get_project(project_id).await {
            Ok(Some(project)) => {
                !project.is_subscription_unpaid
                    && project
                        .current_plan
                        .is_none_or(|plan| plan.satisfies(PlanType::Growth))
            }
            _ => false,
        },
        Err(_) => false,
    };
    if !plan_suffices {
        return Ok(Err(ProjectRefusal::Plan));
    }
    let shown = session
        .resolver
        .sso_shown(&session.user_id, project_id, headers)
        .await
        .map_err(|_| ConsentError::Fault)?;
    Ok(match shown {
        SsoShown::NotAsked => Ok(None),
        SsoShown::Shown(evidence) => Ok(Some(evidence)),
        SsoShown::Awaited => Err(ProjectRefusal::Sso),
    })
}

/// Records the member's approval and issues the code (`ConsentEndpoint.approve`). The chosen
/// project is checked again here: a page is not a place where rules are enforced.
async fn approve(
    state: &McpState,
    session: &ConsentSession<'_>,
    headers: &HeaderMap,
    request: &McpOAuthAuthorizationRequest,
    body: &Value,
) -> Result<String, ConsentError> {
    // A project is one row, however its id is written: Postgres reads a UUID in either case.
    let project_id = body
        .get("projectId")
        .and_then(Value::as_str)
        .filter(|id| is_uuid(id))
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| {
            said(
                ExceptionCode::BadDataException,
                "Choose a project to connect.",
            )
        })?;
    let scopes = granted_scopes(request, body.get("access"))?;
    let sso = project_eligibility(state, session, headers, &project_id)
        .await?
        .map_err(ProjectRefusal::to_error)?;
    state
        .oauth
        .grant_consent(
            request,
            &session.user_id,
            &project_id,
            scopes,
            sso,
            Utc::now(),
        )
        .await
        .map_err(|_| ConsentError::Fault)
}

/// `ObjectID.isValidUUID`: 8-4-4-4-12 hexadecimal digits, in either case.
fn is_uuid(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(at, b)| match at {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// What the grant carries: what the client asked for, narrowed by what the member chose
/// (`getGrantedScopes`). The member can take write away; nothing can add it.
fn granted_scopes(
    request: &McpOAuthAuthorizationRequest,
    access: Option<&Value>,
) -> Result<Vec<McpOAuthScope>, ConsentError> {
    let mut scopes = request.scopes.clone();
    match access.and_then(Value::as_str) {
        // Write spelled out as read and write.
        Some("write") if McpOAuthScope::grants_write(&scopes) => scopes.push(McpOAuthScope::Read),
        Some("write") => {
            return Err(said(
                ExceptionCode::BadDataException,
                "This MCP client asked for read-only access, so that is all it can be given.",
            ))
        }
        Some("read") => {
            scopes.retain(|scope| *scope != McpOAuthScope::Write);
            scopes.push(McpOAuthScope::Read);
        }
        _ => {
            return Err(said(
                ExceptionCode::BadDataException,
                "Choose what the MCP client may do.",
            ))
        }
    }
    Ok(sorted(&scopes))
}

/// Scopes in the order they are written everywhere, each once (`McpOAuthScopeUtil.sort`).
fn sorted(scopes: &[McpOAuthScope]) -> Vec<McpOAuthScope> {
    McpOAuthScope::parse_list(&McpOAuthScope::format_list(scopes)).0
}

/// A consent call's refusal by `UserMiddleware`, answered by whoever refuses it in Node: the
/// middleware itself (`Response.sendErrorResponse`), or, for an API key it cannot use, the
/// express error handler its `next(err)` reaches.
fn refusal_response(refusal: &AuthRefusal, request_id: &str) -> Response {
    let wire = match refusal.refused_by {
        RefusedBy::Middleware => middleware_error_answer(&refusal.error, Some(request_id)),
        RefusedBy::ErrorHandler => route_error_answer(&refusal.error, Some(request_id)),
    };
    let mut resp = envelope(wire.status, wire.body);
    resp.headers_mut().extend(
        wire.retry_after
            .and_then(|seconds| HeaderValue::from_str(&seconds).ok())
            .map(|value| (header::RETRY_AFTER, value)),
    );
    resp
}

/// An error in the API's envelope (`Response.sendErrorResponse`): `{ "message" }`, with the
/// request's reference beside it on a failure of the server's.
pub(crate) fn api_error(code: ExceptionCode, message: &str, request_id: &str) -> Response {
    let wire = build_error_response(
        code,
        message,
        ErrorField::Message,
        None,
        Some(request_id),
        None,
    );
    envelope(wire.status, wire.body)
}

/// A rate-limited consent call, in the API's envelope (`rejectAsApiError`).
pub(crate) fn rate_limit_refusal(refusal: RateLimitRefusal, request_id: &str) -> Response {
    let (code, message) = match refusal {
        RateLimitRefusal::TooManyRequests { .. } => (
            ExceptionCode::TooManyRequestsException,
            crate::oauth::TOO_MANY_REQUESTS_DESCRIPTION,
        ),
        RateLimitRefusal::Unavailable => (
            ExceptionCode::ServiceUnavailableException,
            TRY_AGAIN_LATER_MESSAGE,
        ),
    };
    api_error(code, message, request_id)
}

fn envelope(status: u16, body: Map<String, Value>) -> Response {
    let status = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_response(status, Value::Object(body))
}

/// A success asked for as `?output-type=csv`, sent as `Response.sendJsonObjectResponse` sends
/// it: the answer as the one row of a CSV export (`JsonToCsv.ToCsv([item])`), with
/// `setCsvResponseHeaders`' headers. Its columns are in `serde_json`'s order, not Node's (see
/// [`render_rows_as_csv`]), which matters only for `details`: the other answers have one field.
fn csv_response(answer: &Value) -> Response {
    let row = answer.as_object().cloned().unwrap_or_default();
    let mut resp = (StatusCode::OK, render_rows_as_csv(&[row])).into_response();
    let headers = resp.headers_mut();
    for (name, value) in [
        (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
        (
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"export.csv\"",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (
            header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; frame-ancestors 'none'",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    resp
}

/// JSON as Express sends an object: `application/json; charset=utf-8`.
fn json_response(status: StatusCode, body: Value) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::WritePolicy;
    use crate::oauth::McpOAuthConfig;
    use http_body_util::BodyExt as _;
    use ou_base_api::InMemoryAuthResolver;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    async fn read(
        resp: Response,
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes();
        Ok((status, headers, serde_json::from_slice(&bytes)?))
    }

    /// Each reason a project cannot be chosen, as the page is sent it and as an approval in that
    /// project is refused (`ConsentProjectRefusal`, `toException`).
    #[test]
    fn a_project_is_refused_in_nodes_words() {
        let not_a_member = "You are not a member of this project.";
        for (refusal, code, exception, message) in [
            (
                ProjectRefusal::Plan,
                "plan",
                ExceptionCode::PaymentRequiredException,
                "This project's plan does not include connecting MCP clients. Upgrade the project, or use a different project.",
            ),
            (
                ProjectRefusal::Sso,
                "sso",
                ExceptionCode::NotAuthorizedException,
                "This project requires single sign-on. Sign in to it with SSO in this browser, then connect your MCP client again.",
            ),
            (
                ProjectRefusal::Blocked,
                "blocked",
                ExceptionCode::NotAuthorizedException,
                "Your Project Admin does not allow you to connect MCP clients to this project.",
            ),
            (
                ProjectRefusal::ProjectBlocked,
                "project-blocked",
                ExceptionCode::NotAuthorizedException,
                not_a_member,
            ),
            (
                ProjectRefusal::NotAMember,
                "not-a-member",
                ExceptionCode::NotAuthorizedException,
                not_a_member,
            ),
        ] {
            assert_eq!(refusal.as_str(), code);
            assert_eq!(refusal.to_error(), ConsentError::Said(exception, message));
        }
    }

    /// Project names in the order `String.prototype.localeCompare` gives them, as Node 26's ICU
    /// sorted them.
    #[test]
    fn projects_are_listed_in_the_order_locale_compare_gives() {
        let mut names = vec![
            "Zeta Ops", "f", "acme", "E", "Acme", "2nd team", "_ops", "Beta", " spaced", "Ops",
            "ops", "Missing", "beta", "b", "B", "a b", "ab", "a-b", "a_b", "10", "9", "e",
        ];
        names.sort_by(|a, b| locale_order(a, b));
        assert_eq!(
            names,
            [
                " spaced", "_ops", "10", "2nd team", "9", "a b", "a_b", "a-b", "ab", "acme",
                "Acme", "b", "B", "beta", "Beta", "e", "E", "f", "Missing", "ops", "Ops",
                "Zeta Ops",
            ]
        );

        // Every printable ASCII character, and the ASCII spaces.
        let mut ascii: Vec<String> = (0x20u8..0x7f).map(|b| char::from(b).to_string()).collect();
        ascii.sort_by(|a, b| locale_order(a, b));
        assert_eq!(
            ascii.concat(),
            " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$0123456789aAbBcCdDeEfFgGhHiIjJkKlLmMnNoOpPqQrRsStTuUvVwWxXyYzZ"
        );
        let mut spaces = vec![" ", "\r", "\u{c}", "\u{b}", "\n", "\t"];
        spaces.sort_by(|a, b| locale_order(a, b));
        assert_eq!(spaces, ["\t", "\n", "\u{b}", "\u{c}", "\r", " "]);

        // Case decides only a tie, from the left; a prefix comes first.
        for expected in [
            ["ops", "oPs", "Ops"].as_slice(),
            &["ab", "aB", "Ab", "AB"],
            &["x1", "X1", "x10", "x2"],
            &["", " ", "a", "a "],
        ] {
            let mut sorted = expected.to_vec();
            sorted.reverse();
            sorted.sort_by(|a, b| locale_order(a, b));
            assert_eq!(sorted, expected);
        }

        // Beyond ASCII, after the ASCII characters of the same kind.
        let mut wide = vec!["\u{e9}", "f", "\u{a0}", "~", "\u{663}", "9", "z"];
        wide.sort_by(|a, b| locale_order(a, b));
        assert_eq!(wide, ["~", "\u{a0}", "9", "\u{663}", "f", "z", "\u{e9}"]);
    }

    /// A rate-limited call in the API's envelope (`rejectAsApiError`); a counter that cannot be
    /// reached never refuses a consent call (the bucket fails open), but is answered if it does.
    #[tokio::test]
    async fn a_rate_limited_call_is_refused_in_the_apis_envelope() -> TestResult {
        let request_id = "0123abcd-0000-4000-8000-000000000000";
        let (status, _, body) = read(rate_limit_refusal(
            RateLimitRefusal::TooManyRequests {
                retry_after_secs: 60,
            },
            request_id,
        ))
        .await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::TOO_MANY_REQUESTS,
                json!({"message": "Too many requests. Please try again later."})
            )
        );
        let (status, headers, body) = read(rate_limit_refusal(
            RateLimitRefusal::Unavailable,
            request_id,
        ))
        .await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"message": "Please try again in a few minutes.", "reference": "0123abcd"})
            )
        );
        assert_eq!(
            headers.get(header::CONTENT_TYPE).ok_or("content-type")?,
            "application/json; charset=utf-8"
        );
        assert!(headers.get(header::RETRY_AFTER).is_none());
        Ok(())
    }

    /// Who `requireSession` lets through, in its order: OAuth on, a call from this instance's own
    /// page, a person, and not a credential standing in for one. Each is reached over HTTP too,
    /// except OAuth off, whose routes are not mounted.
    #[test]
    fn only_a_person_on_this_instances_own_page_is_answered() {
        let config = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
        let on = McpState::new(config.clone(), WritePolicy::default());
        let off = McpState::new(
            McpOAuthConfig {
                disabled: true,
                ..config
            },
            WritePolicy::default(),
        );
        let resolver = InMemoryAuthResolver::new("session-secret");
        let page_of = |origin: &'static str| {
            let mut headers = HeaderMap::new();
            headers.insert(header::ORIGIN, HeaderValue::from_static(origin));
            headers
        };
        let page = page_of("https://mcp.oneuptime.test");
        let who = |state: &McpState, headers: &HeaderMap, props: Option<InteractionProps>| {
            let signed_in = props.map(|props| (&resolver as &dyn AuthResolver, props));
            require_session(state, headers, signed_in).map(|session| session.user_id)
        };
        let person = InteractionProps::for_user("Ada", None::<String>);
        let refused = |code, message| Err(ConsentError::Said(code, message));

        assert_eq!(
            who(&off, &page, Some(person.clone())),
            refused(ExceptionCode::BadDataException, OAUTH_OFF_MESSAGE)
        );
        assert_eq!(
            who(&on, &page_of("https://evil.example"), Some(person.clone())),
            refused(ExceptionCode::ForbiddenException, FOREIGN_PAGE_MESSAGE)
        );
        for nobody in [
            None,
            Some(InteractionProps::public()),
            Some(InteractionProps::for_api_key("p", "k", Some("CI"))),
        ] {
            assert_eq!(
                who(&on, &page, nobody),
                refused(ExceptionCode::NotAuthenticatedException, SIGN_IN_MESSAGE)
            );
        }
        for stand_in in [
            // The master API key.
            InteractionProps {
                api_key_name: Some("Master API Key".to_string()),
                ..InteractionProps::master_admin(Some("ada"))
            },
            InteractionProps {
                mcp_oauth_grant_id: Some("grant".to_string()),
                ..person.clone()
            },
            InteractionProps {
                api_key_id: Some("key".to_string()),
                ..person.clone()
            },
        ] {
            assert_eq!(
                who(&on, &page, Some(stand_in)),
                refused(ExceptionCode::NotAuthorizedException, ONLY_A_PERSON_MESSAGE)
            );
        }
        // A person, master admin or not.
        assert_eq!(who(&on, &page, Some(person)), Ok("ada".to_string()));
        assert_eq!(
            who(
                &on,
                &page,
                Some(InteractionProps::master_admin(Some("ada")))
            ),
            Ok("ada".to_string())
        );
    }

    /// With OAuth off nothing is answered but that (`requireSession`). The routes are not mounted
    /// then, so only a call made in-process reaches this.
    #[tokio::test]
    async fn with_oauth_off_a_consent_call_is_told_so() -> TestResult {
        let mut config = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
        config.disabled = true;
        let state = McpState::new(config, WritePolicy::default());
        let resp = answer(
            &state,
            ConsentCall::Details,
            &HeaderMap::new(),
            HashMap::new(),
            &json!({}),
            "0123abcd",
        )
        .await;
        let (status, headers, body) = read(resp).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::BAD_REQUEST,
                json!({"message": OAUTH_OFF_MESSAGE})
            )
        );
        assert_eq!(
            headers.get(header::CACHE_CONTROL).ok_or("cache-control")?,
            "no-store"
        );
        Ok(())
    }
}
