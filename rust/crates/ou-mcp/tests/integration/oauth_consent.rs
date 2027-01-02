//! The authorization endpoint's front channel and the consent screen's calls, pinned to Node's
//! `AuthorizationEndpoint.ts`, `AuthorizationRequest.ts`, `RedirectUri.ts` and
//! `ConsentEndpoint.ts` (`packages/App/FeatureSet/MCP/OAuth`) and `McpOAuthSignedToken.ts`
//! (`packages/Common/Server/Utils/Mcp`).
//!
//! The ticket and redirect vectors were computed with Node 26 from those files' code.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use hmac::{Hmac, Mac};
use http_body_util::BodyExt as _;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan,
    ResolvedApiKey, SsoCheckStatus, SsoEvidence, SsoShown, UserSessionClaims,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    DbError, PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_mcp::*;
use serde_json::{json, Value};
use sha2::Sha256;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tower::ServiceExt as _;
use url::Url;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Reply = (StatusCode, HeaderMap, Value);

const HOST: &str = "mcp.oneuptime.test";
const ORIGIN: &str = "https://mcp.oneuptime.test";
const ISSUER: &str = "https://mcp.oneuptime.test/mcp";
const CONSENT_PAGE: &str = "https://mcp.oneuptime.test/accounts/mcp-authorize";
const SIGNING_KEY: &str = "test-signing-key";
const SESSION_SECRET: &str = "session-signing-secret";
const REDIRECT_URI: &str = "http://127.0.0.1:9000/cb";

/// The member signed in to the consent page.
const MEMBER: &str = "5d0c2f1e-8a47-4b6c-9e21-3f7a1b2c4d5e";

// The member's projects, one for each thing that decides whether a client can be connected.
const ELIGIBLE: &str = "1a000000-0000-4000-8000-000000000001";
const FREE_PLAN: &str = "1a000000-0000-4000-8000-000000000002";
const UNPAID: &str = "1a000000-0000-4000-8000-000000000003";
const NO_BILLING: &str = "1a000000-0000-4000-8000-000000000004";
const NEEDS_SSO: &str = "1a000000-0000-4000-8000-000000000005";
const BLOCKS_MCP: &str = "1a000000-0000-4000-8000-000000000006";
const PROJECT_BLOCKED: &str = "1a000000-0000-4000-8000-000000000007";
const FORMER: &str = "1a000000-0000-4000-8000-000000000008";
const LEFT: &str = "1a000000-0000-4000-8000-000000000009";
const UNKNOWN_PLAN: &str = "1a000000-0000-4000-8000-00000000000a";
/// A project the member is in that no longer exists: not listed.
const VANISHED: &str = "1a000000-0000-4000-8000-00000000000b";
/// A project that exists while billing is enabled, but whose `paymentProviderPlanId` is NULL
/// or unrecognized (so `get_project` returns `current_plan: None` and `get_current_plan` fails).
const MISSING_PLAN_ID: &str = "1a000000-0000-4000-8000-00000000000c";
/// A project with an unrecognized plan ID AND an unpaid subscription while billing is enabled.
const INVALID_PLAN_UNPAID: &str = "1a000000-0000-4000-8000-00000000000d";

const SIGN_IN: &str = "Sign in to OneUptime to continue connecting your MCP client.";
const ONLY_A_PERSON: &str = "Only a signed-in person can connect an MCP client.";
const FOREIGN_PAGE: &str = "This request must come from the OneUptime consent page.";
const EXPIRED: &str =
    "This authorization request has expired. Go back to your MCP client and start connecting again.";
const FAILED: &str = "Something went wrong on our side. Please try again in a few minutes.";
const NOT_A_MEMBER: &str = "You are not a member of this project.";

/// The session store, which can be made to fail as an unreachable one does.
#[derive(Debug)]
struct Sessions {
    inner: InMemoryAuthResolver,
    unavailable: AtomicBool,
    sso_fails: AtomicBool,
}

#[async_trait]
impl AuthResolver for Sessions {
    async fn is_mcp_oauth_enabled(&self) -> bool {
        self.inner.is_mcp_oauth_enabled().await
    }
    async fn verify_mcp_delegation(&self, raw_token: &str) -> Result<McpDelegationClaims, DbError> {
        self.inner.verify_mcp_delegation(raw_token).await
    }
    async fn resolve_api_key(&self, key_uuid: Uuid) -> Result<Option<ResolvedApiKey>, DbError> {
        self.inner.resolve_api_key(key_uuid).await
    }
    async fn resolve_user_session(&self, raw_token: &str) -> Result<UserSessionClaims, DbError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(DbError::ServiceUnavailable(
                "The session store could not be reached.".to_string(),
            ));
        }
        self.inner.resolve_user_session(raw_token).await
    }
    async fn is_user_blocked(&self, user_id: &str) -> Result<bool, DbError> {
        self.inner.is_user_blocked(user_id).await
    }
    async fn get_project(&self, project_id: &str) -> Result<Option<ProjectAuthState>, DbError> {
        self.inner.get_project(project_id).await
    }
    // Mirrors `PgAuthResolver::get_current_plan`: returns `Ok(None)` only when billing is off
    // (`NO_BILLING`), `Ok(Some(plan))` when the project has a recognized plan, and `Err` when
    // billing is enabled and the project is missing or its plan ID is missing/unrecognized.
    async fn get_current_plan(&self, project_id: &str) -> Result<Option<ProjectPlan>, DbError> {
        if project_id.eq_ignore_ascii_case(NO_BILLING) {
            return Ok(None);
        }
        let Some(project) = self.inner.get_project(project_id).await? else {
            return Err(DbError::BadData("Project not found".to_string()));
        };
        match project.current_plan {
            Some(plan) => Ok(Some(ProjectPlan {
                plan,
                is_subscription_unpaid: project.is_subscription_unpaid,
            })),
            None => Err(DbError::BadData("Plan ID is invalid".to_string())),
        }
    }
    async fn check_project_sso(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoCheckStatus, DbError> {
        if self.sso_fails.load(Ordering::SeqCst) {
            return Err(DbError::Database("the SSO lookup failed".to_string()));
        }
        self.inner
            .check_project_sso(user_id, project_id, headers)
            .await
    }
    async fn sso_shown(
        &self,
        user_id: &str,
        project_id: &str,
        headers: &HeaderMap,
    ) -> Result<SsoShown, DbError> {
        if self.sso_fails.load(Ordering::SeqCst) {
            return Err(DbError::Database("the SSO lookup failed".to_string()));
        }
        self.inner.sso_shown(user_id, project_id, headers).await
    }
    async fn get_user_global_permissions(
        &self,
        user_id: &str,
    ) -> Result<UserGlobalAccessPermission, DbError> {
        self.inner.get_user_global_permissions(user_id).await
    }
    async fn get_user_tenant_permissions(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<UserTenantAccessPermission>, DbError> {
        self.inner
            .get_user_tenant_permissions(user_id, project_id)
            .await
    }
    async fn get_user_team_ids(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Vec<String>, DbError> {
        self.inner.get_user_team_ids(user_id, project_id).await
    }
}

/// The members' standing, which can be made to fail as an unreachable database does.
#[derive(Debug, Default)]
struct Standing {
    inner: InMemoryLiveAccessChecker,
    fails: AtomicBool,
}

#[async_trait]
impl LiveAccessChecker for Standing {
    async fn check_live_access(
        &self,
        user_id: &str,
        project_id: &str,
        sso: Option<&SsoEvidence>,
    ) -> Result<Option<LiveUserAccess>, String> {
        if self.fails.load(Ordering::SeqCst) {
            return Err("the database could not be reached".to_string());
        }
        self.inner.check_live_access(user_id, project_id, sso).await
    }
}

/// The projects' names, which can be made to fail as an unreachable database does.
#[derive(Debug, Default)]
struct Directory {
    inner: InMemoryProjectDirectory,
    fails: AtomicBool,
}

#[async_trait]
impl ProjectDirectory for Directory {
    async fn project_names(&self, project_ids: &[String]) -> Result<Vec<(String, String)>, String> {
        if self.fails.load(Ordering::SeqCst) {
            return Err("the database could not be reached".to_string());
        }
        self.inner.project_names(project_ids).await
    }
}

struct Harness {
    app: Router,
    state: Arc<McpState>,
    sessions: Arc<Sessions>,
    standing: Arc<Standing>,
    directory: Arc<Directory>,
}

fn member() -> LiveUserAccess {
    LiveUserAccess {
        user_id: MEMBER.to_string(),
        user_email: "ada@example.com".to_string(),
        user_name: "Ada Lovelace".to_string(),
        user_active: true,
        is_project_member: true,
        project_active: true,
        has_authorize_mcp_permission: true,
        sso_fresh: true,
        permissions: vec![UserPermission::allow("ProjectOwner")],
    }
}

fn project(id: &str) -> ProjectAuthState {
    ProjectAuthState {
        project_id: id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    }
}

fn harness() -> Harness {
    harness_on(McpOAuthConfig::new("https", HOST, SIGNING_KEY))
}

fn harness_on(config: McpOAuthConfig) -> Harness {
    let sessions = Arc::new(Sessions {
        inner: InMemoryAuthResolver::new(SESSION_SECRET),
        unavailable: AtomicBool::new(false),
        sso_fails: AtomicBool::new(false),
    });
    let standing = Arc::new(Standing::default());
    let directory = Arc::new(Directory::default());
    for (id, name, auth, live) in [
        (
            ELIGIBLE,
            "Zeta Ops",
            Some(project(ELIGIBLE)),
            Some(member()),
        ),
        (
            FREE_PLAN,
            "acme",
            Some(ProjectAuthState {
                current_plan: Some(PlanType::Free),
                ..project(FREE_PLAN)
            }),
            Some(member()),
        ),
        (
            UNPAID,
            "Acme",
            Some(ProjectAuthState {
                is_subscription_unpaid: true,
                ..project(UNPAID)
            }),
            Some(member()),
        ),
        // Where billing is off there is no plan, and everything passes.
        (
            NO_BILLING,
            "2nd team",
            Some(ProjectAuthState {
                current_plan: None,
                ..project(NO_BILLING)
            }),
            Some(member()),
        ),
        (
            NEEDS_SSO,
            "_ops",
            Some(ProjectAuthState {
                requires_sso: true,
                ..project(NEEDS_SSO)
            }),
            Some(member()),
        ),
        (
            BLOCKS_MCP,
            " spaced",
            Some(project(BLOCKS_MCP)),
            Some(LiveUserAccess {
                has_authorize_mcp_permission: false,
                ..member()
            }),
        ),
        (
            PROJECT_BLOCKED,
            "Ops",
            Some(ProjectAuthState {
                is_blocked: true,
                ..project(PROJECT_BLOCKED)
            }),
            Some(LiveUserAccess {
                project_active: false,
                ..member()
            }),
        ),
        (
            FORMER,
            "Former",
            Some(project(FORMER)),
            Some(LiveUserAccess {
                is_project_member: false,
                ..member()
            }),
        ),
        (LEFT, "ops", Some(project(LEFT)), None),
        // A project whose plan cannot be read has not got this one.
        (UNKNOWN_PLAN, "Missing", None, Some(member())),
        // Projects that exist while billing is on, with NULL/unrecognized `paymentProviderPlanId`
        // (`get_project` yields `current_plan: None`, `get_current_plan` returns `Err`).
        (
            MISSING_PLAN_ID,
            "Mid Onboarding",
            Some(ProjectAuthState {
                current_plan: None,
                is_subscription_unpaid: false,
                ..project(MISSING_PLAN_ID)
            }),
            Some(member()),
        ),
        (
            INVALID_PLAN_UNPAID,
            "Mid Unpaid",
            Some(ProjectAuthState {
                current_plan: None,
                is_subscription_unpaid: true,
                ..project(INVALID_PLAN_UNPAID)
            }),
            Some(member()),
        ),
    ] {
        directory.inner.insert(id, name);
        if let Some(auth) = auth {
            sessions.inner.add_project(auth);
        }
        if let Some(live) = live {
            standing.inner.upsert(id, live);
        }
    }
    sessions.inner.set_user_global_permissions(
        MEMBER,
        UserGlobalAccessPermission {
            project_ids: [
                ELIGIBLE,
                FREE_PLAN,
                UNPAID,
                NO_BILLING,
                NEEDS_SSO,
                BLOCKS_MCP,
                PROJECT_BLOCKED,
                FORMER,
                LEFT,
                UNKNOWN_PLAN,
                VANISHED,
                MISSING_PLAN_ID,
                INVALID_PLAN_UNPAID,
            ]
            .map(String::from)
            .to_vec(),
            global_permissions: Vec::new(),
        },
    );
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let oauth = Arc::new(McpOAuthServer::new(
        config,
        Arc::new(CimdResolver::new()),
        standing.clone(),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth,
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            Arc::new(InMemoryApiKeyVerifier::new()),
        )
        .with_consent_auth(sessions.clone())
        .with_project_directory(directory.clone()),
    );
    Harness {
        app: build_router(Arc::clone(&state)),
        state,
        sessions,
        standing,
        directory,
    }
}

/// A browser session for `user_id`, carrying the address and name a session's access token
/// carries when `labelled`.
fn session_of(user_id: &str, labelled: bool) -> Result<String, Box<dyn std::error::Error>> {
    let claims = if labelled {
        json!({
            "userId": user_id,
            "sessionId": format!("session-of-{user_id}"),
            "isMasterAdmin": false,
            "email": "ada@example.com",
            "name": "Ada Lovelace",
        })
    } else {
        json!({"userId": user_id, "isMasterAdmin": false})
    };
    Ok(ou_crypto::sign_hs256_jwt(&claims, SESSION_SECRET)?)
}

/// What OneUptime's own consent page sends with `token` as its session.
fn from_page(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("content-type", "application/json".to_string()),
        ("cookie", format!("user-token={token}")),
        ("origin", ORIGIN.to_string()),
        ("sec-fetch-site", "same-origin".to_string()),
    ]
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, String)],
    body: Option<String>,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, value.as_str());
    }
    let resp = app
        .clone()
        .oneshot(builder.body(body.map_or_else(Body::empty, Body::from))?)
        .await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await?.to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
    };
    Ok((status, headers, value))
}

async fn consent(
    h: &Harness,
    call: &str,
    headers: &[(&str, String)],
    body: Value,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let uri = format!("/mcp/oauth/consent/{call}");
    send(&h.app, Method::POST, &uri, headers, Some(body.to_string())).await
}

fn header_of<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The value of `name` in `url`'s query.
fn query_value(url: &str, name: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
    Ok(Url::parse(url)?
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned()))
}

fn verifier() -> String {
    "v".repeat(50)
}

fn form(pairs: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
}

fn authorize_uri(pairs: &[(&str, &str)]) -> String {
    format!("/mcp/oauth/authorize?{}", form(pairs))
}

/// Registers a public client, as Claude Code does.
async fn register(app: &Router) -> Result<String, Box<dyn std::error::Error>> {
    register_at(app, REDIRECT_URI).await
}

/// Registers a public client whose answers go to `redirect_uri`.
async fn register_at(
    app: &Router,
    redirect_uri: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let metadata = json!({
        "redirect_uris": [redirect_uri],
        "token_endpoint_auth_method": "none",
        "client_name": "Claude Code",
        "client_uri": "https://claude.example",
    });
    let (status, _, body) = send(
        app,
        Method::POST,
        "/mcp/oauth/register",
        &[("content-type", "application/json".to_string())],
        Some(metadata.to_string()),
    )
    .await?;
    if status != StatusCode::CREATED {
        return Err(format!("registration refused: {status} {body}").into());
    }
    Ok(body["client_id"].as_str().ok_or("client_id")?.to_string())
}

/// Registers a client and opens an authorization request asking for `scope`, returning the
/// client and the ticket the browser carries to the consent page.
async fn open(h: &Harness, scope: &str) -> Result<(String, String), Box<dyn std::error::Error>> {
    let client = register(&h.app).await?;
    let challenge = Pkce::compute_challenge(&verifier());
    let uri = authorize_uri(&[
        ("response_type", "code"),
        ("client_id", &client),
        ("redirect_uri", REDIRECT_URI),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("scope", scope),
        ("state", "st/1"),
    ]);
    let (status, headers, _) = send(&h.app, Method::GET, &uri, &[], None).await?;
    if status != StatusCode::FOUND {
        return Err(format!("authorization refused: {status}").into());
    }
    let location = header_of(&headers, "location").ok_or("location")?;
    let ticket = query_value(location, "request")?.ok_or("no ticket")?;
    Ok((client, ticket))
}

/// Collects the tokens the code in `redirect_url` is for, and who they act as.
async fn redeem(
    h: &Harness,
    client: &str,
    redirect_url: &str,
) -> Result<(String, AuthenticatedOAuthPrincipal), Box<dyn std::error::Error>> {
    let code = query_value(redirect_url, "code")?.ok_or("no code")?;
    let verifier = verifier();
    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", REDIRECT_URI),
        ("code_verifier", &verifier),
        ("client_id", client),
    ]);
    let (status, _, tokens) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/token",
        &[(
            "content-type",
            "application/x-www-form-urlencoded".to_string(),
        )],
        Some(body),
    )
    .await?;
    if status != StatusCode::OK {
        return Err(format!("token refused: {status} {tokens}").into());
    }
    let access = tokens["access_token"].as_str().ok_or("access_token")?;
    let principal = h
        .state
        .oauth
        .authenticate_access_token(access, Utc::now())
        .await
        .map_err(|refusal| format!("{refusal:?}"))?;
    Ok((
        tokens["scope"].as_str().ok_or("scope")?.to_string(),
        principal,
    ))
}

/// A request as `AuthorizationRequest.parse` leaves one, for a ticket made here.
fn request_for(
    client_id: &str,
    client_kind: McpOAuthClientKind,
    redirect_uri: &str,
) -> McpOAuthAuthorizationRequest {
    McpOAuthAuthorizationRequest {
        client_id: client_id.to_string(),
        client_kind,
        client_name: "Crafted".to_string(),
        client_uri: None,
        redirect_uri: redirect_uri.to_string(),
        code_challenge: Pkce::compute_challenge(&verifier()),
        state: Some("st".to_string()),
        scopes: vec![McpOAuthScope::Read],
        resource: ISSUER.to_string(),
    }
}

fn ticket_of(request: &McpOAuthAuthorizationRequest) -> Result<String, Box<dyn std::error::Error>> {
    Ok(request
        .to_ticket(SIGNING_KEY, Utc::now())
        .ok_or("too large to carry")?)
}

// ============================================================================
// The ticket (McpOAuthSignedToken, AuthorizationRequest.toTicket / fromTicket)
// ============================================================================

/// 2026-07-01T12:00:00Z, when the Node vectors were signed.
fn signed_at() -> Result<DateTime<Utc>, Box<dyn std::error::Error>> {
    Ok(DateTime::from_timestamp_millis(1_782_907_200_000).ok_or("time")?)
}

/// A request from a client named by its metadata document, whose name and state hold what
/// JSON has to escape.
fn first_vector() -> McpOAuthAuthorizationRequest {
    McpOAuthAuthorizationRequest {
        client_id: "https://client.example/meta.json".to_string(),
        client_kind: McpOAuthClientKind::MetadataDocument,
        client_name: "Zed \"Editor\" \u{e9}\u{2028}".to_string(),
        client_uri: Some("https://client.example".to_string()),
        redirect_uri: REDIRECT_URI.to_string(),
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string(),
        state: Some("st\u{1}/\\".to_string()),
        scopes: vec![McpOAuthScope::Read, McpOAuthScope::Write],
        resource: ISSUER.to_string(),
    }
}

/// A registered client with no name, no home page and no state.
fn second_vector() -> McpOAuthAuthorizationRequest {
    McpOAuthAuthorizationRequest {
        client_id: "1f0e2d3c-4b5a-4968-8776-655443322110".to_string(),
        client_kind: McpOAuthClientKind::Registered,
        client_name: String::new(),
        client_uri: None,
        redirect_uri: "cursor://callback".to_string(),
        code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".to_string(),
        state: None,
        scopes: vec![McpOAuthScope::Read],
        resource: ISSUER.to_string(),
    }
}

/// A token of the ticket's purpose over `payload`, signed by hand.
fn hand_signed(payload: &str) -> Result<String, Box<dyn std::error::Error>> {
    let payload = URL_SAFE_NO_PAD.encode(payload);
    let key = ou_crypto::derive_purpose_key(SIGNING_KEY, AUTHORIZATION_REQUEST_KEY_LABEL);
    let mut mac = Hmac::<Sha256>::new_from_slice(&key).map_err(|err| err.to_string())?;
    mac.update(format!("v1.{payload}").as_bytes());
    let signature = URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes());
    Ok(format!("v1.{payload}.{signature}"))
}

#[test]
fn a_ticket_is_written_and_signed_byte_for_byte_as_node_writes_it() -> TestResult {
    let now = signed_at()?;
    for (request, payload, signature) in [
        (
            first_vector(),
            concat!(
                r#"{"v":1,"c":{"ci":"https://client.example/meta.json","ck":"metadata-document","#,
                r#""cn":"Zed \"Editor\" "#,
                "\u{e9}\u{2028}",
                r#"","cu":"https://client.example","ru":"http://127.0.0.1:9000/cb","#,
                r#""cc":"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM","st":"st\u0001/\\","#,
                r#""sc":"mcp:read mcp:write","rs":"https://mcp.oneuptime.test/mcp"},"#,
                r#""i":1782907200000,"x":1782907800000}"#,
            ),
            concat!("h5e72Rin9jgG36Gs", "xEfmnPlSPbRl5j0ZsU2TDI6BE9k"),
        ),
        (
            second_vector(),
            concat!(
                r#"{"v":1,"c":{"ci":"1f0e2d3c-4b5a-4968-8776-655443322110","ck":"registered","#,
                r#""cn":"","ru":"cursor://callback","#,
                r#""cc":"E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM","#,
                r#""sc":"mcp:read","rs":"https://mcp.oneuptime.test/mcp"},"#,
                r#""i":1782907200000,"x":1782907800000}"#,
            ),
            concat!("N3jhZXR61n2ytNvw", "3lHdvEvnDvp0IyUECtltHA6ZdqM"),
        ),
    ] {
        let expected = format!("v1.{}.{signature}", URL_SAFE_NO_PAD.encode(payload));
        assert_eq!(
            request.to_ticket(SIGNING_KEY, now).as_deref(),
            Some(expected.as_str())
        );
        assert_eq!(hand_signed(payload)?, expected);
        assert_eq!(
            McpOAuthAuthorizationRequest::from_ticket(&expected, SIGNING_KEY, now),
            Some(request)
        );
    }
    Ok(())
}

#[test]
fn a_ticket_is_good_for_ten_minutes_where_it_was_made_and_as_it_was_made() -> TestResult {
    let now = signed_at()?;
    let request = second_vector();
    let ticket = request.to_ticket(SIGNING_KEY, now).ok_or("ticket")?;
    let read = |ticket: &str, at: DateTime<Utc>, key: &str| {
        McpOAuthAuthorizationRequest::from_ticket(ticket, key, at)
    };
    let ms = Duration::milliseconds;

    // Until its ten minutes are up; issued at most five minutes ahead of this server's clock.
    assert_eq!(
        read(&ticket, now + ms(599_999), SIGNING_KEY),
        Some(request.clone())
    );
    assert_eq!(read(&ticket, now + ms(600_000), SIGNING_KEY), None);
    assert!(read(&ticket, now - ms(300_000), SIGNING_KEY).is_some());
    assert_eq!(read(&ticket, now - ms(300_001), SIGNING_KEY), None);

    // Under its own key and for its own purpose only.
    assert_eq!(read(&ticket, now, "another-signing-key"), None);
    let elsewhere = McpOAuthSignedToken::new("oneuptime:mcp:oauth:elsewhere:v1", 3500);
    assert!(elsewhere.verify(SIGNING_KEY, &ticket, now).is_none());
    assert!(AUTHORIZATION_REQUEST_TICKET
        .verify(SIGNING_KEY, &ticket, now)
        .is_some());

    // Exactly as it was made.
    let (payload, signature) = ticket
        .strip_prefix("v1.")
        .and_then(|rest| rest.split_once('.'))
        .ok_or("shape")?;
    let other_last = if signature.ends_with('A') { "B" } else { "A" };
    let short = signature.get(1..).ok_or("signature")?;
    for altered in [
        format!("v1.{payload}A.{signature}"),
        format!("v1.{payload}.{short}{other_last}"),
        format!("v2.{payload}.{signature}"),
        format!("v1.{payload}"),
        format!("v1.{payload}.{signature}.A"),
        format!("v1.{payload}.{short}"),
        format!("v1.{payload}.{signature}A"),
        format!("v1.{payload}.{}", signature.replacen('A', "+", 1)),
        format!("v1.{}.{signature}", payload.replacen('e', "+", 1)),
        format!("v1..{signature}"),
        format!(" v1.{payload}.{signature}"),
    ] {
        assert_eq!(read(&altered, now, SIGNING_KEY), None, "{altered}");
    }

    // No longer than the consent page takes, which is checked before anything else.
    let mut too_large = request.clone();
    too_large.state = Some("\u{1}".repeat(1024));
    assert_eq!(too_large.to_ticket(SIGNING_KEY, now), None);
    let empty = AUTHORIZATION_REQUEST_TICKET
        .sign(SIGNING_KEY, "{}", 600, now)
        .ok_or("signed")?;
    let fits = McpOAuthSignedToken::new(AUTHORIZATION_REQUEST_KEY_LABEL, empty.len());
    let too_short = McpOAuthSignedToken::new(AUTHORIZATION_REQUEST_KEY_LABEL, empty.len() - 1);
    assert!(fits.verify(SIGNING_KEY, &empty, now).is_some());
    assert!(too_short.verify(SIGNING_KEY, &empty, now).is_none());
    assert_eq!(too_short.sign(SIGNING_KEY, "{}", 600, now), None);
    assert_eq!(
        fits.sign(SIGNING_KEY, "{}", 600, now).as_deref(),
        Some(empty.as_str())
    );
    Ok(())
}

#[test]
fn only_a_version_one_envelope_of_whole_times_is_read() -> TestResult {
    let now = signed_at()?;
    let envelope =
        |v: &str, c: &str, i: &str, x: &str| format!(r#"{{"v":{v},"c":{c},"i":{i},"x":{x}}}"#);
    let (issued, expires) = ("1782907200000", "1782907800000");
    let read = |payload: &str| -> Result<bool, Box<dyn std::error::Error>> {
        Ok(AUTHORIZATION_REQUEST_TICKET
            .verify(SIGNING_KEY, &hand_signed(payload)?, now)
            .is_some())
    };
    for (v, c, i, x, verifies) in [
        ("1", "{}", issued, expires, true),
        ("1.0", "{}", issued, expires, true),
        ("1", "{}", "1.7829072e12", expires, true),
        ("2", "{}", issued, expires, false),
        ("\"1\"", "{}", issued, expires, false),
        ("1", "[]", issued, expires, false),
        ("1", "null", issued, expires, false),
        ("1", "\"c\"", issued, expires, false),
        ("1", "{}", "1782907200000.5", expires, false),
        ("1", "{}", "\"1782907200000\"", expires, false),
        ("1", "{}", issued, "9007199254740993", false),
        ("1", "{}", issued, "null", false),
    ] {
        let payload = envelope(v, c, i, x);
        assert_eq!(read(&payload)?, verifies, "{payload}");
    }
    for payload in [
        format!(r#"{{"c":{{}},"i":{issued},"x":{expires}}}"#),
        format!(r#"{{"v":1,"i":{issued},"x":{expires}}}"#),
        format!(r#"{{"v":1,"c":{{}},"x":{expires}}}"#),
        format!(r#"{{"v":1,"c":{{}},"i":{issued}}}"#),
        "[1]".to_string(),
        "not json".to_string(),
    ] {
        assert!(!read(&payload)?, "{payload}");
    }
    Ok(())
}

#[test]
fn a_ticket_describes_a_request_only_when_it_holds_what_the_server_writes() -> TestResult {
    let now = signed_at()?;
    let base = json!({
        "ci": "c", "ck": "registered", "cn": "n", "ru": "cursor://cb",
        "cc": "x", "sc": "mcp:read", "rs": "r"
    });
    let read = |claims: &Value| -> Result<Option<McpOAuthAuthorizationRequest>, Box<dyn std::error::Error>> {
        let ticket = AUTHORIZATION_REQUEST_TICKET
            .sign(SIGNING_KEY, &claims.to_string(), 600, now)
            .ok_or("signed")?;
        Ok(McpOAuthAuthorizationRequest::from_ticket(&ticket, SIGNING_KEY, now))
    };
    let with = |name: &str, value: Option<Value>| {
        let mut claims = base.clone();
        if let Some(members) = claims.as_object_mut() {
            match value {
                Some(value) => members.insert(name.to_string(), value),
                None => members.remove(name),
            };
        }
        claims
    };
    let plain = McpOAuthAuthorizationRequest {
        client_id: "c".to_string(),
        client_kind: McpOAuthClientKind::Registered,
        client_name: "n".to_string(),
        client_uri: None,
        redirect_uri: "cursor://cb".to_string(),
        code_challenge: "x".to_string(),
        state: None,
        scopes: vec![McpOAuthScope::Read],
        resource: "r".to_string(),
    };
    assert_eq!(read(&base)?, Some(plain.clone()));

    for (name, value) in [
        ("ci", None),
        ("ci", Some(json!(""))),
        ("ci", Some(json!(5))),
        ("ck", None),
        ("ck", Some(json!("public"))),
        ("cn", None),
        ("cn", Some(Value::Null)),
        ("ru", None),
        ("ru", Some(json!(""))),
        ("cc", Some(json!(1))),
        ("st", Some(json!(5))),
        ("st", Some(Value::Null)),
        ("sc", None),
        ("rs", Some(json!(false))),
    ] {
        assert_eq!(read(&with(name, value.clone()))?, None, "{name}: {value:?}");
    }

    // What may be left out, and what is read as it is.
    for (name, value, expected) in [
        (
            "st",
            json!(""),
            McpOAuthAuthorizationRequest {
                state: Some(String::new()),
                ..plain.clone()
            },
        ),
        ("cu", json!(""), plain.clone()),
        ("cu", json!(5), plain.clone()),
        (
            "cu",
            json!("https://client.example/"),
            McpOAuthAuthorizationRequest {
                client_uri: Some("https://client.example/".to_string()),
                ..plain.clone()
            },
        ),
        (
            "ck",
            json!("metadata-document"),
            McpOAuthAuthorizationRequest {
                client_kind: McpOAuthClientKind::MetadataDocument,
                ..plain.clone()
            },
        ),
        (
            "sc",
            json!("offline_access mcp:write nope mcp:write"),
            McpOAuthAuthorizationRequest {
                scopes: vec![McpOAuthScope::Write, McpOAuthScope::OfflineAccess],
                ..plain.clone()
            },
        ),
    ] {
        assert_eq!(
            read(&with(name, Some(value.clone())))?,
            Some(expected),
            "{name}: {value}"
        );
    }
    Ok(())
}

// ============================================================================
// Redirect URIs (RedirectUri.withParameters / getDisplayTarget) and where each outcome goes
// ============================================================================

#[test]
fn a_redirect_uri_is_given_its_parameters_as_url_search_params_sets_them() -> TestResult {
    let h = "https://h/mcp";
    for (uri, parameters, expected) in [
        (
            "http://127.0.0.1:9000/cb",
            vec![("code", Some("oumcp_ac_x")), ("state", None), ("iss", Some(ISSUER))],
            "http://127.0.0.1:9000/cb?code=oumcp_ac_x&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp",
        ),
        (
            "http://127.0.0.1:9000/cb?x=a%20b&state=old&y=1&state=older",
            vec![("code", Some("c d+e")), ("state", Some("s/1~*'()!")), ("iss", Some(h))],
            "http://127.0.0.1:9000/cb?x=a+b&state=s%2F1%7E*%27%28%29%21&y=1&code=c+d%2Be&iss=https%3A%2F%2Fh%2Fmcp",
        ),
        (
            "cursor://callback?x=1",
            vec![
                ("error", Some("access_denied")),
                ("error_description", Some("The request was denied.")),
                ("state", Some("")),
                ("iss", Some(h)),
            ],
            "cursor://callback?x=1&error=access_denied&error_description=The+request+was+denied.&state=&iss=https%3A%2F%2Fh%2Fmcp",
        ),
        (
            "com.example.app:/callback",
            vec![
                ("error", Some("invalid_request")),
                ("error_description", Some("state must be a single value of at most 1024 characters.")),
                ("iss", Some(h)),
            ],
            "com.example.app:/callback?error=invalid_request&error_description=state+must+be+a+single+value+of+at+most+1024+characters.&iss=https%3A%2F%2Fh%2Fmcp",
        ),
        (
            "https://Example.COM:443/a%7e/b?q=%7E%2a&r",
            vec![("code", Some("\u{e9}\u{1f600}")), ("iss", Some(h))],
            "https://example.com/a%7e/b?q=%7E*&r=&code=%C3%A9%F0%9F%98%80&iss=https%3A%2F%2Fh%2Fmcp",
        ),
        (
            CONSENT_PAGE,
            vec![("request", Some("v1.abc_-.def"))],
            "https://mcp.oneuptime.test/accounts/mcp-authorize?request=v1.abc_-.def",
        ),
        (
            CONSENT_PAGE,
            vec![("error", Some("missing_client_id"))],
            "https://mcp.oneuptime.test/accounts/mcp-authorize?error=missing_client_id",
        ),
    ] {
        assert_eq!(
            with_parameters(uri, &parameters).as_deref(),
            Some(expected),
            "{uri}"
        );
    }
    // Where `new URL` throws.
    assert_eq!(with_parameters("not a url", &[("code", Some("c"))]), None);

    // The redirects the endpoints build, with this server named as `iss`.
    let config = McpOAuthConfig::new("https", "h", SIGNING_KEY);
    assert_eq!(
        error_redirect(
            &config,
            "cursor://callback?x=1",
            Some(""),
            "access_denied",
            "The request was denied."
        )
        .as_deref(),
        Some("cursor://callback?x=1&error=access_denied&error_description=The+request+was+denied.&state=&iss=https%3A%2F%2Fh%2Fmcp")
    );
    let request = McpOAuthAuthorizationRequest {
        redirect_uri: "http://127.0.0.1:9000/cb?x=a%20b&state=old&y=1&state=older".to_string(),
        state: Some("s/1~*'()!".to_string()),
        ..second_vector()
    };
    assert_eq!(
        success_redirect(&config, &request, "c d+e").as_deref(),
        Some("http://127.0.0.1:9000/cb?x=a+b&state=s%2F1%7E*%27%28%29%21&y=1&code=c+d%2Be&iss=https%3A%2F%2Fh%2Fmcp")
    );
    Ok(())
}

#[test]
fn the_consent_page_names_where_the_browser_will_go_as_node_does() {
    for (uri, target) in [
        ("http://127.0.0.1:9000/cb", "127.0.0.1:9000"),
        ("https://Client.Example:443/cb", "client.example"),
        ("http://[::1]:8080/x", "[::1]:8080"),
        ("cursor://callback/x", "cursor://callback"),
        ("cursor://Callback:99/x", "cursor://Callback:99"),
        ("com.example.app:/callback", "com.example.app:"),
        ("not a url", "not a url"),
        ("vscode://ms-vscode.x/cb?y=1", "vscode://ms-vscode.x"),
    ] {
        assert_eq!(redirect_display_target(uri), target, "{uri}");
    }
}

#[test]
fn every_outcome_of_an_authorization_request_is_an_address_to_send_the_browser_to() -> TestResult {
    use AuthorizationDisplayErrorCode as Display;
    let config = McpOAuthConfig::new("https", HOST, SIGNING_KEY);
    let now = Utc::now();
    let codes = [
        Display::OAuthDisabled,
        Display::MissingClientId,
        Display::UnknownClient,
        Display::ClientMetadataUnavailable,
        Display::ClientMetadataInvalid,
        Display::MissingRedirectUri,
        Display::RedirectUriMismatch,
        Display::InvalidRequest,
        Display::RequestTooLarge,
        Display::ServerError,
    ];
    assert_eq!(
        codes.map(Display::as_str),
        [
            "oauth_disabled",
            "missing_client_id",
            "unknown_client",
            "client_metadata_unavailable",
            "client_metadata_invalid",
            "missing_redirect_uri",
            "redirect_uri_mismatch",
            "invalid_request",
            "request_too_large",
            "server_error",
        ]
    );

    // Stage one: the consent page, with a code it words itself.
    for code in codes {
        assert_eq!(
            authorization_location(&config, Err(AuthorizationRefusal::Display(code)), now)?,
            format!("{CONSENT_PAGE}?error={}", code.as_str())
        );
    }
    // Stage two: the client, at its verified redirect URI, where that is the person's own machine.
    let refused = |redirect_uri: &str, state: Option<&str>| AuthorizationRefusal::Client {
        redirect_uri: redirect_uri.to_string(),
        state: state.map(str::to_string),
        error: OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_request",
            "response_type must be \"code\".",
        ),
    };
    assert_eq!(
        authorization_location(&config, Err(refused(REDIRECT_URI, Some("st"))), now)?,
        "http://127.0.0.1:9000/cb?error=invalid_request&error_description=response_type+must+be+%22code%22.&state=st&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp"
    );
    // Anywhere else, nobody has yet agreed to be sent: the person is told on the consent page.
    for elsewhere in [
        "https://client.example/cb",
        "cursor://callback",
        "not a url",
    ] {
        assert_eq!(
            authorization_location(&config, Err(refused(elsewhere, Some("st"))), now)?,
            format!("{CONSENT_PAGE}?error=invalid_request"),
            "{elsewhere}"
        );
    }
    // A good request: the consent page with its ticket; one too large to carry is shown as that.
    let location = authorization_location(&config, Ok(second_vector()), now)?;
    let ticket = query_value(&location, "request")?.ok_or("ticket")?;
    assert_eq!(
        location,
        format!("{CONSENT_PAGE}?request={ticket}"),
        "a ticket is written as it is"
    );
    assert_eq!(
        McpOAuthAuthorizationRequest::from_ticket(&ticket, SIGNING_KEY, now),
        Some(second_vector())
    );
    let mut too_large = second_vector();
    too_large.state = Some("\u{1}".repeat(1024));
    assert_eq!(
        authorization_location(&config, Ok(too_large.clone()), now)?,
        format!("{CONSENT_PAGE}?error=request_too_large")
    );

    // Where not even the consent page's address can be written, the server's own error is
    // answered instead; a good request's client is told, where it is on the person's own machine.
    let server_error = |result: Result<String, OAuthError>| {
        result
            .err()
            .map(|err| (err.status, err.code, err.description))
    };
    let unexpected = Some((
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "The authorization server encountered an unexpected error.".to_string(),
    ));
    let unwritable = McpOAuthConfig::new("https", "bad host", SIGNING_KEY);
    assert_eq!(
        server_error(authorization_location(
            &unwritable,
            Err(AuthorizationRefusal::Display(Display::MissingClientId)),
            now
        )),
        unexpected
    );
    assert_eq!(
        server_error(authorization_location(&unwritable, Ok(too_large), now)),
        unexpected
    );
    assert_eq!(
        server_error(authorization_location(
            &unwritable,
            Ok(second_vector()),
            now
        )),
        unexpected
    );
    let on_this_machine = McpOAuthAuthorizationRequest {
        redirect_uri: REDIRECT_URI.to_string(),
        ..second_vector()
    };
    assert_eq!(
        authorization_location(&unwritable, Ok(on_this_machine), now)?,
        "http://127.0.0.1:9000/cb?error=server_error&error_description=The+authorization+server+encountered+an+unexpected+error.&iss=https%3A%2F%2Fbad+host%2Fmcp"
    );
    Ok(())
}

#[tokio::test]
async fn with_oauth_off_no_authorization_request_is_started() -> TestResult {
    let mut config = McpOAuthConfig::new("https", HOST, SIGNING_KEY);
    config.disabled = true;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(10));
    let oauth = McpOAuthServer::new(
        config.clone(),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    );
    let checked = oauth
        .check_authorization(AuthorizeParams {
            response_type: "code".to_string(),
            client_id: "any".to_string(),
            redirect_uri: REDIRECT_URI.to_string(),
            code_challenge: Pkce::compute_challenge(&verifier()),
            code_challenge_method: "S256".to_string(),
            scope: ParamValue::Absent,
            state: ParamValue::Absent,
            resource: None,
        })
        .await;
    assert_eq!(
        checked,
        Err(AuthorizationRefusal::Display(
            AuthorizationDisplayErrorCode::OAuthDisabled
        ))
    );
    assert_eq!(
        authorization_location(&config, checked, Utc::now())?,
        format!("{CONSENT_PAGE}?error=oauth_disabled")
    );
    Ok(())
}

// ============================================================================
// The authorization endpoint over HTTP (AuthorizationEndpoint.handle)
// ============================================================================

#[tokio::test]
async fn an_authorization_request_goes_on_to_the_consent_page_with_its_ticket() -> TestResult {
    let h = harness();
    let client = register(&h.app).await?;
    let challenge = Pkce::compute_challenge(&verifier());
    let pairs = [
        ("response_type", "code"),
        ("client_id", client.as_str()),
        ("redirect_uri", REDIRECT_URI),
        ("code_challenge", challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("scope", "openid mcp:write offline_access"),
        ("state", "st/1"),
        ("resource", ISSUER),
    ];
    let expected = McpOAuthAuthorizationRequest {
        client_id: client.clone(),
        client_kind: McpOAuthClientKind::Registered,
        client_name: "Claude Code".to_string(),
        client_uri: Some("https://claude.example/".to_string()),
        redirect_uri: REDIRECT_URI.to_string(),
        code_challenge: challenge.clone(),
        state: Some("st/1".to_string()),
        scopes: vec![
            McpOAuthScope::Read,
            McpOAuthScope::Write,
            McpOAuthScope::OfflineAccess,
        ],
        resource: ISSUER.to_string(),
    };
    // As a link the browser opens, and as a form it posts (RFC 6749 section 3.1).
    for (method, uri, headers, body) in [
        (Method::GET, authorize_uri(&pairs), Vec::new(), None),
        (
            Method::POST,
            "/mcp/oauth/authorize".to_string(),
            vec![(
                "content-type",
                "application/x-www-form-urlencoded".to_string(),
            )],
            Some(form(&pairs)),
        ),
    ] {
        let (status, headers, body) = send(&h.app, method.clone(), &uri, &headers, body).await?;
        assert_eq!((status, body), (StatusCode::FOUND, Value::Null), "{method}");
        // Never kept, and leaving no Referer behind: the address carries the state and challenge.
        assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
        assert_eq!(header_of(&headers, "pragma"), Some("no-cache"));
        assert_eq!(header_of(&headers, "referrer-policy"), Some("no-referrer"));
        let location = header_of(&headers, "location").ok_or("location")?;
        let ticket = query_value(location, "request")?.ok_or("ticket")?;
        assert_eq!(location, format!("{CONSENT_PAGE}?request={ticket}"));
        assert_eq!(
            McpOAuthAuthorizationRequest::from_ticket(&ticket, SIGNING_KEY, Utc::now()),
            Some(expected.clone())
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_client_that_cannot_be_verified_is_never_sent_anything() -> TestResult {
    let h = harness();
    let client = register(&h.app).await?;
    let challenge = Pkce::compute_challenge(&verifier());
    let too_large_state = "\u{1}".repeat(1024);
    let shown = |code: &str| format!("{CONSENT_PAGE}?error={code}");
    for (pairs, expected) in [
        // Who is asking comes first: a request wrong in every way is refused for that.
        (
            vec![
                ("response_type", "token"),
                ("redirect_uri", "https://evil.example/"),
            ],
            shown("missing_client_id"),
        ),
        (
            vec![
                ("client_id", "no-such-client"),
                ("redirect_uri", REDIRECT_URI),
            ],
            shown("unknown_client"),
        ),
        (
            vec![("client_id", client.as_str()), ("response_type", "token")],
            shown("missing_redirect_uri"),
        ),
        (
            vec![
                ("client_id", client.as_str()),
                ("redirect_uri", "https://evil.example/cb"),
                ("response_type", "code"),
            ],
            shown("redirect_uri_mismatch"),
        ),
        // A request too large to carry to the consent page is not started.
        (
            vec![
                ("response_type", "code"),
                ("client_id", client.as_str()),
                ("redirect_uri", REDIRECT_URI),
                ("code_challenge", challenge.as_str()),
                ("code_challenge_method", "S256"),
                ("state", too_large_state.as_str()),
            ],
            shown("request_too_large"),
        ),
    ] {
        let (status, headers, _) =
            send(&h.app, Method::GET, &authorize_uri(&pairs), &[], None).await?;
        assert_eq!(
            (status, header_of(&headers, "location")),
            (StatusCode::FOUND, Some(expected.as_str()))
        );
        assert_eq!(header_of(&headers, "referrer-policy"), Some("no-referrer"));
    }
    Ok(())
}

/// Anybody may register a client, so a link to OneUptime never takes the person who opens it on
/// to an address of the client's by itself: what is wrong with the request is said on OneUptime's
/// own page. A good request goes to the consent page, as ever, which names where it leads.
#[tokio::test]
async fn nobody_is_sent_on_to_a_client_elsewhere_before_they_agree_to_it() -> TestResult {
    let h = harness();
    let challenge = Pkce::compute_challenge(&verifier());
    for redirect_uri in [
        "https://client.example/oauth/callback",
        "cursor://callback",
        "com.example.app:/callback",
    ] {
        let client = register_at(&h.app, redirect_uri).await?;
        let good = [
            ("response_type", "code"),
            ("client_id", client.as_str()),
            ("redirect_uri", redirect_uri),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", "st/1"),
        ];
        let long_state = "s".repeat(1025);
        for (name, wrong) in [
            ("response_type", Some("token")),
            ("response_type", None),
            ("code_challenge", None),
            ("code_challenge", Some("short")),
            ("code_challenge_method", Some("plain")),
            ("resource", Some("https://elsewhere.example/mcp")),
            ("state", Some(long_state.as_str())),
        ] {
            let mut pairs = good.to_vec();
            pairs.retain(|(existing, _)| *existing != name);
            pairs.extend(wrong.map(|value| (name, value)));
            let (status, headers, _) =
                send(&h.app, Method::GET, &authorize_uri(&pairs), &[], None).await?;
            assert_eq!(
                (status, header_of(&headers, "location")),
                (
                    StatusCode::FOUND,
                    Some(format!("{CONSENT_PAGE}?error=invalid_request").as_str())
                ),
                "{redirect_uri} {name}"
            );
            assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
        }
        let (status, headers, _) =
            send(&h.app, Method::GET, &authorize_uri(&good), &[], None).await?;
        let location = header_of(&headers, "location").ok_or("location")?;
        let ticket = query_value(location, "request")?.ok_or("ticket")?;
        assert_eq!(
            (status, location),
            (
                StatusCode::FOUND,
                format!("{CONSENT_PAGE}?request={ticket}").as_str()
            )
        );
        let request = McpOAuthAuthorizationRequest::from_ticket(&ticket, SIGNING_KEY, Utc::now())
            .ok_or("no request")?;
        assert_eq!(request.redirect_uri, redirect_uri);
    }
    Ok(())
}

/// A client on the person's own machine, which waits there for its answer: sending the browser
/// back to it takes nobody anywhere.
#[tokio::test]
async fn a_verified_client_hears_what_is_wrong_at_its_redirect_uri() -> TestResult {
    let h = harness();
    let client = register(&h.app).await?;
    let challenge = Pkce::compute_challenge(&verifier());
    let request = |extra: &[(&'static str, &'static str)]| {
        let mut pairs = vec![
            ("response_type", "code".to_string()),
            ("client_id", client.clone()),
            ("redirect_uri", REDIRECT_URI.to_string()),
            ("code_challenge", challenge.clone()),
            ("code_challenge_method", "S256".to_string()),
        ];
        for (name, value) in extra {
            pairs.retain(|(existing, _)| existing != name);
            pairs.push((*name, (*value).to_string()));
        }
        let pairs: Vec<(&str, &str)> = pairs.iter().map(|(n, v)| (*n, v.as_str())).collect();
        authorize_uri(&pairs)
    };
    let long_state = "s".repeat(1025);
    for (uri, expected) in [
        (
            request(&[("response_type", "token"), ("state", "s 1")]),
            "http://127.0.0.1:9000/cb?error=unsupported_response_type&error_description=response_type+must+be+%22code%22.&state=s+1&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp".to_string(),
        ),
        (
            request(&[("resource", "https://elsewhere.example/mcp"), ("state", "")]),
            "http://127.0.0.1:9000/cb?error=invalid_target&error_description=The+resource+must+be+https%3A%2F%2Fmcp.oneuptime.test%2Fmcp.&state=&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp".to_string(),
        ),
        // A state that is itself unusable is not echoed.
        (
            format!("{}&state={long_state}", request(&[])),
            "http://127.0.0.1:9000/cb?error=invalid_request&error_description=state+must+be+a+single+value+of+at+most+1024+characters.&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp".to_string(),
        ),
        (
            format!("{}&state=a&state=b", request(&[("scope", "mcp:read")])),
            "http://127.0.0.1:9000/cb?error=invalid_request&error_description=state+must+be+a+single+value+of+at+most+1024+characters.&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp".to_string(),
        ),
    ] {
        let (status, headers, _) = send(&h.app, Method::GET, &uri, &[], None).await?;
        assert_eq!(
            (status, header_of(&headers, "location")),
            (StatusCode::FOUND, Some(expected.as_str())),
            "{uri}"
        );
        assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    }
    Ok(())
}

#[tokio::test]
async fn a_consent_page_address_that_cannot_be_written_is_the_servers_own_error() -> TestResult {
    let h = harness_on(McpOAuthConfig::new("https", "bad host", SIGNING_KEY));
    let (status, headers, body) =
        send(&h.app, Method::GET, "/mcp/oauth/authorize", &[], None).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({
                "error": "server_error",
                "error_description": "The authorization server encountered an unexpected error."
            })
        )
    );
    assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    assert!(headers.get(header::LOCATION).is_none());
    Ok(())
}

// ============================================================================
// The consent calls (ConsentEndpoint)
// ============================================================================

#[tokio::test]
async fn the_details_say_who_asks_for_what_and_where_it_can_be_granted() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:write").await?;
    let session = session_of(MEMBER, true)?;
    let listed = |id: &str, name: &str, refusal: Option<&str>| json!({"id": id, "name": name, "isEligible": refusal.is_none(), "refusal": refusal});
    let details = |needs_sso: Option<&str>| {
        json!({
            "client": {
                "name": "Claude Code",
                "verifiedHost": null,
                "uri": "https://claude.example/",
                "redirectTarget": "127.0.0.1:9000",
                "isLoopbackRedirect": true,
            },
            "requestedAccess": "write",
            "user": {"email": "ada@example.com", "name": "Ada Lovelace"},
            // In the order localeCompare gives; a project that cannot be chosen is listed with
            // why, and one that no longer exists is not listed.
            "projects": [
                listed(BLOCKS_MCP, " spaced", Some("blocked")),
                listed(NEEDS_SSO, "_ops", needs_sso),
                listed(NO_BILLING, "2nd team", None),
                listed(FREE_PLAN, "acme", Some("plan")),
                listed(UNPAID, "Acme", Some("plan")),
                listed(FORMER, "Former", Some("not-a-member")),
                listed(MISSING_PLAN_ID, "Mid Onboarding", Some("plan")),
                listed(INVALID_PLAN_UNPAID, "Mid Unpaid", Some("plan")),
                listed(UNKNOWN_PLAN, "Missing", Some("plan")),
                listed(LEFT, "ops", Some("not-a-member")),
                listed(PROJECT_BLOCKED, "Ops", Some("project-blocked")),
                listed(ELIGIBLE, "Zeta Ops", None),
            ],
        })
    };
    let (status, headers, body) = consent(
        &h,
        "details",
        &from_page(&session),
        json!({"request": ticket}),
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, details(Some("sso"))));
    assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    assert_eq!(
        header_of(&headers, "content-type"),
        Some("application/json; charset=utf-8")
    );

    // The project's SSO is read from this browser session.
    let mut signed_in_with_sso = from_page(&session);
    signed_in_with_sso.push(("x-sso-verified", "1".to_string()));
    let (status, _, body) = consent(
        &h,
        "details",
        &signed_in_with_sso,
        json!({"request": ticket}),
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, details(None)));

    // A read-only request, from a member in no project, whose session carries no name.
    let (_, read_only) = open(&h, "mcp:read").await?;
    let newcomer = session_of("6e1d3f2a-9b58-4c7d-8f32-4a8b2c3d5e6f", false)?;
    let (status, _, body) = consent(
        &h,
        "details",
        &from_page(&newcomer),
        json!({"request": read_only}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        (&body["requestedAccess"], &body["user"], &body["projects"]),
        (
            &json!("read"),
            &json!({"email": "", "name": ""}),
            &json!([])
        )
    );

    // A client named by its metadata document is shown with the host that document is served
    // from; an app's redirect URI by its scheme.
    for (client_id, host) in [
        ("https://client.example/meta.json", "client.example"),
        (
            "https://client.example:8443/meta.json",
            "client.example:8443",
        ),
        ("https://CLIENT.example:443/m", "client.example"),
    ] {
        let ticket = ticket_of(&request_for(
            client_id,
            McpOAuthClientKind::MetadataDocument,
            "cursor://callback/x",
        ))?;
        let (status, _, body) = consent(
            &h,
            "details",
            &from_page(&newcomer),
            json!({"request": ticket}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            body["client"],
            json!({
                "name": "Crafted",
                "verifiedHost": host,
                "uri": null,
                "redirectTarget": "cursor://callback",
                "isLoopbackRedirect": false,
            })
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_approval_records_the_grant_and_sends_the_browser_back_with_a_code() -> TestResult {
    let h = harness();
    let (client, ticket) = open(&h, "mcp:write offline_access").await?;
    let session = session_of(MEMBER, true)?;
    let approve = |project: &str, access: &str| {
        // The member is the session's, whoever the body names.
        json!({"request": ticket, "projectId": project, "access": access, "userId": "someone-else"})
    };

    let (status, headers, body) = consent(
        &h,
        "approve",
        &from_page(&session),
        approve(ELIGIBLE, "write"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    let redirect_url = body["redirectUrl"].as_str().ok_or("redirectUrl")?;
    let code = query_value(redirect_url, "code")?.ok_or("code")?;
    assert_eq!(
        redirect_url,
        format!(
            "{REDIRECT_URI}?code={code}&state=st%2F1&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp"
        )
    );
    let (scope, principal) = redeem(&h, &client, redirect_url).await?;
    assert_eq!(scope, "mcp:read mcp:write offline_access");
    assert_eq!(
        (principal.user_id.as_str(), principal.project_id.as_str()),
        (MEMBER, ELIGIBLE)
    );

    // The member may take write away. A ticket is not spent by an approval: until it expires,
    // it can be approved again.
    let (status, _, body) = consent(
        &h,
        "approve",
        &from_page(&session),
        approve(NO_BILLING, "read"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (scope, principal) = redeem(
        &h,
        &client,
        body["redirectUrl"].as_str().ok_or("redirectUrl")?,
    )
    .await?;
    assert_eq!(scope, "mcp:read offline_access");
    assert_eq!(principal.project_id, NO_BILLING);

    // A project that requires SSO, from a browser session that completed it.
    let mut with_sso = from_page(&session);
    with_sso.push(("x-sso-verified", "1".to_string()));
    let (status, _, body) = consent(&h, "approve", &with_sso, approve(NEEDS_SSO, "write")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn the_member_chooses_a_project_and_may_take_write_away_but_never_add_it() -> TestResult {
    let h = harness();
    let (client, read_only) = open(&h, "mcp:read").await?;
    let headers = from_page(&session_of(MEMBER, true)?);
    let refused = |message: &str| (StatusCode::BAD_REQUEST, json!({ "message": message }));
    let reply = |reply: Reply| (reply.0, reply.2);

    // A project id has to be one, in its usual form; it is asked about before the access.
    for project in [
        Value::Null,
        json!(5),
        json!(ELIGIBLE.replace('-', "")),
        json!(format!("{{{ELIGIBLE}}}")),
    ] {
        let body = json!({"request": read_only, "projectId": project, "access": "admin"});
        assert_eq!(
            reply(consent(&h, "approve", &headers, body).await?),
            refused("Choose a project to connect."),
            "{project}"
        );
    }
    // What is no ID at all is refused before that, where the member's teams in it are read.
    let body = json!({"request": read_only, "projectId": "nope", "access": "read"});
    assert_eq!(
        reply(consent(&h, "approve", &headers, body).await?),
        refused("Invalid ID for \"projectId\" in the query: the ObjectID \"nope\". An ID is a UUID, such as \"550e8400-e29b-41d4-a716-446655440000\".")
    );
    // Upper case is a UUID too, of the same project.
    let body =
        json!({"request": read_only, "projectId": ELIGIBLE.to_uppercase(), "access": "read"});
    let (status, _, body) = consent(&h, "approve", &headers, body).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (_, principal) = redeem(
        &h,
        &client,
        body["redirectUrl"].as_str().ok_or("redirectUrl")?,
    )
    .await?;
    assert_eq!(principal.project_id, ELIGIBLE);

    for (access, message) in [
        (
            json!("write"),
            "This MCP client asked for read-only access, so that is all it can be given.",
        ),
        (Value::Null, "Choose what the MCP client may do."),
        (json!("admin"), "Choose what the MCP client may do."),
        (json!(["read"]), "Choose what the MCP client may do."),
    ] {
        let body = json!({"request": read_only, "projectId": ELIGIBLE, "access": access});
        assert_eq!(
            reply(consent(&h, "approve", &headers, body).await?),
            refused(message),
            "{access}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_approval_is_refused_in_a_project_it_cannot_be_granted_in() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:read").await?;
    let headers = from_page(&session_of(MEMBER, true)?);
    let plan = "This project's plan does not include connecting MCP clients. Upgrade the project, or use a different project.";
    for (project, status, message) in [
        (FREE_PLAN, StatusCode::PAYMENT_REQUIRED, plan),
        (UNPAID, StatusCode::PAYMENT_REQUIRED, plan),
        (MISSING_PLAN_ID, StatusCode::PAYMENT_REQUIRED, plan),
        (INVALID_PLAN_UNPAID, StatusCode::PAYMENT_REQUIRED, plan),
        (
            BLOCKS_MCP,
            StatusCode::UNPROCESSABLE_ENTITY,
            "Your Project Admin does not allow you to connect MCP clients to this project.",
        ),
        (
            PROJECT_BLOCKED,
            StatusCode::UNPROCESSABLE_ENTITY,
            NOT_A_MEMBER,
        ),
        (FORMER, StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER),
        (LEFT, StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER),
    ] {
        let body = json!({"request": ticket, "projectId": project, "access": "read"});
        let (got, headers, body) = consent(&h, "approve", &headers, body).await?;
        assert_eq!(
            (got, body),
            (status, json!({ "message": message })),
            "{project}"
        );
        assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    }

    // The project is the request's tenant, which the session is first resolved in
    // (UserMiddleware): one that does not exist, or whose SSO this session has not completed,
    // is refused there, in its words.
    for (project, status) in [
        (UNKNOWN_PLAN, StatusCode::METHOD_NOT_ALLOWED),
        (NEEDS_SSO, StatusCode::NOT_ACCEPTABLE),
    ] {
        let body = json!({"request": ticket, "projectId": project, "access": "read"});
        let (got, headers, _) = consent(&h, "approve", &headers, body).await?;
        assert_eq!(got, status, "{project}");
        assert!(headers.get(header::CACHE_CONTROL).is_none());
    }
    Ok(())
}

#[tokio::test]
async fn a_denial_sends_the_browser_back_with_access_denied() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:read").await?;
    // The session may be sent as a bearer token too (UserMiddleware's fallback).
    let session = session_of(MEMBER, true)?;
    let headers = [
        ("content-type", "application/json".to_string()),
        ("authorization", format!("Bearer {session}")),
    ];
    let (status, headers, body) = consent(&h, "deny", &headers, json!({"request": ticket})).await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::OK,
            json!({"redirectUrl": "http://127.0.0.1:9000/cb?error=access_denied&error_description=The+request+was+denied.&state=st%2F1&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp"})
        )
    );
    assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    Ok(())
}

/// A success asked for as CSV is the answer as one row of an export
/// (`Response.sendJsonObjectResponse`); a refusal is the API's envelope all the same.
#[tokio::test]
async fn an_answer_asked_for_as_csv_is_one_row_of_an_export() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:read").await?;
    let session = session_of(MEMBER, true)?;
    let deny = |query: &str| format!("/mcp/oauth/consent/deny{query}");
    let body = || Some(json!({ "request": ticket }).to_string());
    let (status, headers, reply) = send(
        &h.app,
        Method::POST,
        &deny("?output-type=csv"),
        &from_page(&session),
        body(),
    )
    .await?;
    assert_eq!(
        (status, reply),
        (
            StatusCode::OK,
            json!(concat!(
                "\"redirectUrl\"\n",
                "\"http://127.0.0.1:9000/cb?error=access_denied&error_description=The+request+was+denied.&state=st%2F1&iss=https%3A%2F%2Fmcp.oneuptime.test%2Fmcp\""
            ))
        )
    );
    for (name, value) in [
        ("content-type", "text/csv; charset=utf-8"),
        ("content-disposition", "attachment; filename=\"export.csv\""),
        ("x-content-type-options", "nosniff"),
        (
            "content-security-policy",
            "sandbox; default-src 'none'; frame-ancestors 'none'",
        ),
        ("cache-control", "no-store"),
    ] {
        assert_eq!(header_of(&headers, name), Some(value), "{name}");
    }

    // Asked for in any other way, it is JSON; a refusal is JSON however it was asked for.
    for query in ["?output-type=CSV", "?output-type=json", ""] {
        let (status, headers, reply) = send(
            &h.app,
            Method::POST,
            &deny(query),
            &from_page(&session),
            body(),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        assert!(reply["redirectUrl"].is_string(), "{query}");
        assert_eq!(
            header_of(&headers, "content-type"),
            Some("application/json; charset=utf-8")
        );
    }
    let (status, headers, reply) = send(
        &h.app,
        Method::POST,
        &deny("?output-type=csv"),
        &[("content-type", "application/json".to_string())],
        body(),
    )
    .await?;
    assert_eq!(
        (status, reply),
        (StatusCode::UNAUTHORIZED, json!({ "message": SIGN_IN }))
    );
    assert_eq!(
        header_of(&headers, "content-type"),
        Some("application/json; charset=utf-8")
    );
    Ok(())
}

#[tokio::test]
async fn only_a_person_signed_in_on_oneuptimes_own_page_may_answer() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:read").await?;
    let session = session_of(MEMBER, true)?;
    let json_only = || vec![("content-type", "application/json".to_string())];
    let with = |mut headers: Vec<(&'static str, String)>, name: &'static str, value: String| {
        headers.push((name, value));
        headers
    };
    let body = json!({"request": ticket, "projectId": ELIGIBLE, "access": "read"});

    // Nobody signed in: the 401 that sends the page to sign in, for every call, whatever project
    // it names: `UserMiddleware` lets a request made by no one through, its project unread.
    let nowhere = json!({"request": ticket, "projectId": "1a000000-0000-4000-8000-0000000000ff"});
    for (call, body) in [
        ("details", &body),
        ("approve", &body),
        ("deny", &body),
        ("approve", &nowhere),
    ] {
        let (status, headers, reply) = consent(&h, call, &json_only(), body.clone()).await?;
        assert_eq!(
            (status, reply),
            (StatusCode::UNAUTHORIZED, json!({ "message": SIGN_IN })),
            "{call}"
        );
        assert_eq!(header_of(&headers, "cache-control"), Some("no-store"));
    }

    // From another site's page, signed in or not.
    let signed_in = || {
        vec![
            ("content-type", "application/json".to_string()),
            ("cookie", format!("user-token={session}")),
        ]
    };
    let foreign = [
        with(signed_in(), "origin", "https://evil.example".to_string()),
        with(signed_in(), "sec-fetch-site", "cross-site".to_string()),
        with(json_only(), "origin", "https://evil.example".to_string()),
        with(json_only(), "origin", "null".to_string()),
    ];
    for headers in foreign {
        let (status, _, reply) = consent(&h, "approve", &headers, body.clone()).await?;
        assert_eq!(
            (status, reply),
            (StatusCode::FORBIDDEN, json!({ "message": FOREIGN_PAGE }))
        );
    }

    // An API key is nobody here; the master key and a connected client are somebody, but not a
    // person at the consent page.
    let project_key = Uuid::new_v4();
    h.sessions.inner.add_project_api_key(
        project_key,
        ELIGIBLE,
        Uuid::new_v4().to_string(),
        "CI",
        UserTenantAccessPermission::default(),
        false,
    );
    let master_key = Uuid::new_v4();
    h.sessions
        .inner
        .set_master_api_key(master_key, Some(MEMBER.to_string()));
    let delegation = format!("delegation-{}", Uuid::new_v4());
    h.sessions.inner.add_mcp_token(
        delegation.clone(),
        McpDelegationClaims {
            grant_id: Uuid::new_v4().to_string(),
            client_id: "client".to_string(),
            client_name: "Claude Code".to_string(),
            user_id: MEMBER.to_string(),
            project_id: ELIGIBLE.to_string(),
            can_write: true,
        },
    );
    h.sessions.inner.set_user_tenant_permissions(
        MEMBER,
        ELIGIBLE,
        UserTenantAccessPermission::default(),
        Vec::new(),
    );
    for (headers, status, message) in [
        (
            with(json_only(), "apikey", project_key.to_string()),
            StatusCode::UNAUTHORIZED,
            SIGN_IN,
        ),
        (
            with(json_only(), "apikey", master_key.to_string()),
            StatusCode::UNPROCESSABLE_ENTITY,
            ONLY_A_PERSON,
        ),
        (
            with(json_only(), "x-oneuptime-mcp-delegation", delegation),
            StatusCode::UNPROCESSABLE_ENTITY,
            ONLY_A_PERSON,
        ),
    ] {
        let (got, _, reply) = consent(&h, "approve", &headers, body.clone()).await?;
        assert_eq!((got, reply), (status, json!({ "message": message })));
    }
    // A key that is no key: `ProjectMiddleware` hands it to the express error handler.
    let (status, headers, reply) = consent(
        &h,
        "approve",
        &with(json_only(), "apikey", "not-a-key".to_string()),
        body.clone(),
    )
    .await?;
    assert_eq!(
        (status, reply),
        (
            StatusCode::BAD_REQUEST,
            json!({ "error": "Invalid API Key" })
        )
    );
    assert!(headers.get(header::CACHE_CONTROL).is_none());

    // A session UserMiddleware cannot use is refused there, in its own words: one that does not
    // verify, a blocked member's, and one the session store could not be asked about.
    let (status, headers, _) =
        consent(&h, "details", &from_page("not-a-session"), body.clone()).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert!(headers.get(header::CACHE_CONTROL).is_none());
    let blocked = "7f2e4a3b-0c69-4d8e-9a43-5b9c3d4e6f70";
    h.sessions.inner.block_user(blocked);
    let (status, _, reply) = consent(
        &h,
        "details",
        &from_page(&session_of(blocked, true)?),
        body.clone(),
    )
    .await?;
    assert_ne!(status, StatusCode::OK);
    assert_eq!(
        reply["message"],
        json!("Your account has been blocked. Please contact your administrator.")
    );
    h.sessions.unavailable.store(true, Ordering::SeqCst);
    let (status, headers, _) = consent(&h, "details", &from_page(&session), body).await?;
    assert_eq!(
        (status, header_of(&headers, "retry-after")),
        (StatusCode::SERVICE_UNAVAILABLE, Some("5"))
    );
    Ok(())
}

#[tokio::test]
async fn a_request_the_page_cannot_vouch_for_has_expired() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:read").await?;
    let headers = from_page(&session_of(MEMBER, true)?);
    let request = request_for("client", McpOAuthClientKind::Registered, REDIRECT_URI);
    let stale = request
        .to_ticket(SIGNING_KEY, Utc::now() - Duration::minutes(11))
        .ok_or("ticket")?;
    let forged = request
        .to_ticket("another-signing-key", Utc::now())
        .ok_or("ticket")?;
    for sent in [
        Value::Null,
        json!(5),
        json!([ticket]),
        json!(stale),
        json!(forged),
        json!(format!("{ticket}A")),
    ] {
        for call in ["details", "approve", "deny"] {
            let body = json!({"request": sent, "projectId": ELIGIBLE, "access": "read"});
            let (status, _, reply) = consent(&h, call, &headers, body).await?;
            assert_eq!(
                (status, reply),
                (StatusCode::BAD_REQUEST, json!({ "message": EXPIRED })),
                "{call} {sent}"
            );
        }
    }
    // Who is asking is settled first.
    let (status, _, _) = consent(
        &h,
        "deny",
        &[("content-type", "application/json".to_string())],
        json!({}),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    Ok(())
}

#[tokio::test]
async fn a_consent_call_that_fails_inside_the_server_says_only_that_it_failed() -> TestResult {
    let h = harness();
    let (_, ticket) = open(&h, "mcp:read").await?;
    let mut headers = from_page(&session_of(MEMBER, true)?);
    headers.push((
        "x-request-id",
        "0123abcd-0000-4000-8000-000000000000".to_string(),
    ));
    // Not what went wrong: that describes the inside of the server. The request's reference,
    // to find what did.
    let failed = (
        StatusCode::INTERNAL_SERVER_ERROR,
        json!({"message": FAILED, "reference": "0123abcd"}),
    );
    let approve = json!({"request": ticket, "projectId": ELIGIBLE, "access": "read"});
    let details = json!({"request": ticket});
    let answer = |call: &'static str, body: Value| {
        let headers = headers.clone();
        let h = &h;
        async move {
            let (status, reply_headers, reply) = consent(h, call, &headers, body).await?;
            assert_eq!(header_of(&reply_headers, "cache-control"), Some("no-store"));
            Ok::<_, Box<dyn std::error::Error>>((status, reply))
        }
    };

    // A member's standing that cannot be read.
    h.standing.fails.store(true, Ordering::SeqCst);
    assert_eq!(answer("details", details.clone()).await?, failed);
    assert_eq!(answer("approve", approve.clone()).await?, failed);
    h.standing.fails.store(false, Ordering::SeqCst);

    // Projects whose names cannot be read.
    h.directory.fails.store(true, Ordering::SeqCst);
    assert_eq!(answer("details", details.clone()).await?, failed);
    h.directory.fails.store(false, Ordering::SeqCst);

    // A project's SSO that cannot be asked about.
    h.sessions.sso_fails.store(true, Ordering::SeqCst);
    assert_eq!(answer("details", details).await?, failed);
    h.sessions.sso_fails.store(false, Ordering::SeqCst);

    // A ticket this server signed that describes what it never checks: a redirect URI that is
    // no URL, a metadata document's address that is none.
    let nowhere = ticket_of(&request_for(
        "client",
        McpOAuthClientKind::Registered,
        "not a url",
    ))?;
    for call in ["approve", "deny"] {
        let body = json!({"request": nowhere, "projectId": ELIGIBLE, "access": "read"});
        assert_eq!(answer(call, body).await?, failed, "{call}");
    }
    let nameless = ticket_of(&request_for(
        "not a url",
        McpOAuthClientKind::MetadataDocument,
        REDIRECT_URI,
    ))?;
    assert_eq!(
        answer("details", json!({ "request": nameless })).await?,
        failed
    );
    Ok(())
}

#[tokio::test]
async fn a_rate_limited_consent_call_is_refused_in_the_apis_envelope() -> TestResult {
    let h = harness();
    h.state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Consent, 0);
    let headers = from_page(&session_of(MEMBER, true)?);
    for call in ["details", "approve", "deny"] {
        let (status, reply_headers, body) = consent(&h, call, &headers, json!({})).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::TOO_MANY_REQUESTS,
                json!({"message": "Too many requests. Please try again later."})
            ),
            "{call}"
        );
        let retry_after: u64 = header_of(&reply_headers, "retry-after")
            .ok_or("retry-after")?
            .parse()?;
        assert!((1..=900).contains(&retry_after));
        // Counted before the endpoint, which is what says no-store.
        assert!(reply_headers.get(header::CACHE_CONTROL).is_none());
    }
    Ok(())
}
