//! The MCP authorization server over HTTP, pinned to the Node implementation in
//! `packages/App/FeatureSet/MCP/OAuth` (ConsentEndpoint, TokenEndpoint, RevocationEndpoint,
//! ClientAuthentication, OAuthRoutes) and `packages/Common/Server/Middleware/McpOAuthRateLimit.ts`.

use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_mcp::*;
use ou_security::{InMemoryRateLimitStore, ManualClock, McpOAuthRateLimitConfig};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::Write as _;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REDIRECT_URI: &str = "http://127.0.0.1:9000/cb";

/// `INVALID_CODE_DESCRIPTION` and `INVALID_REFRESH_TOKEN_DESCRIPTION` in `TokenEndpoint.ts`.
const INVALID_CODE_DESCRIPTION: &str =
    "The authorization code is invalid, expired or has already been used.";
const INVALID_REFRESH_TOKEN_DESCRIPTION: &str =
    "The refresh token is invalid, expired or has been revoked.";

fn member(user_id: &str) -> LiveUserAccess {
    LiveUserAccess {
        user_id: user_id.to_string(),
        user_email: format!("{user_id}@example.com"),
        user_name: format!("Member {user_id}"),
        user_active: true,
        is_project_member: true,
        project_active: true,
        has_authorize_mcp_permission: true,
        sso_fresh: true,
        permissions: vec!["ProjectOwner".to_string()],
    }
}

struct Harness {
    state: Arc<McpState>,
    app: Router,
    sessions: Arc<InMemoryAuthResolver>,
    live: Arc<InMemoryLiveAccessChecker>,
}

fn harness() -> Harness {
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    live.upsert("proj-1", member("user-1"));
    live.upsert("proj-1", member("user-2"));
    harness_with(live.clone(), live)
}

/// A harness whose OAuth server asks `checker` about members (`live` is kept for tests that
/// change the in-memory standing).
fn harness_with(
    live: Arc<InMemoryLiveAccessChecker>,
    checker: Arc<dyn LiveAccessChecker>,
) -> Harness {
    build_harness(live, checker, CimdResolver::new())
}

fn build_harness(
    live: Arc<InMemoryLiveAccessChecker>,
    checker: Arc<dyn LiveAccessChecker>,
    cimd: CimdResolver,
) -> Harness {
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    build_harness_counting_with(live, checker, cimd, McpRateLimiter::new(cache))
}

/// The usual harness, counting requests with `limiter`.
fn harness_counting_with(limiter: McpRateLimiter) -> Harness {
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    build_harness_counting_with(live.clone(), live, CimdResolver::new(), limiter)
}

fn build_harness_counting_with(
    live: Arc<InMemoryLiveAccessChecker>,
    checker: Arc<dyn LiveAccessChecker>,
    cimd: CimdResolver,
    limiter: McpRateLimiter,
) -> Harness {
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
    let oauth = Arc::new(McpOAuthServer::new(
        cfg,
        Arc::new(cimd),
        checker,
        Arc::new(limiter),
    ));
    let api_keys = Arc::new(InMemoryApiKeyVerifier::new());
    api_keys.insert(
        "rw-api-key-1",
        ApiKeyIdentity {
            project_id: Some("proj-1".to_string()),
            key_name: "RW Key".to_string(),
            permissions: BTreeSet::from(["ProjectOwner".to_string()]),
            can_write: true,
            is_master_admin: false,
        },
    );
    let sessions = Arc::new(InMemoryAuthResolver::new("session-signing-secret"));
    let state = Arc::new(
        McpState::with_components(
            Arc::new(McpCatalog::build_from_schema_ir()),
            oauth,
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            api_keys,
        )
        .with_consent_auth(sessions.clone()),
    );
    let app = build_router(Arc::clone(&state));
    Harness {
        state,
        app,
        sessions,
        live,
    }
}

fn session_token(h: &Harness, user_id: &str) -> Result<String, Box<dyn std::error::Error>> {
    Ok(h.sessions.sign_user_jwt(&UserSessionClaims {
        user_id: user_id.to_string(),
        session_id: Some(format!("session-of-{user_id}")),
        is_master_admin: false,
        exp: None,
    })?)
}

async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    headers: &[(&str, String)],
    body: Option<String>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, value.as_str());
    }
    let req = builder.body(body.map_or_else(Body::empty, Body::from))?;
    let resp = app.clone().oneshot(req).await?;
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

fn json_headers() -> Vec<(&'static str, String)> {
    vec![("content-type", "application/json".to_string())]
}

fn with_session(token: &str) -> Vec<(&'static str, String)> {
    vec![
        ("content-type", "application/json".to_string()),
        ("cookie", format!("user-token={token}")),
    ]
}

/// Registers a public client and opens an authorization request for it, returning
/// `(client_id, verifier, request_id)`.
async fn open_request(
    h: &Harness,
    scope: &str,
) -> Result<(String, String, String), Box<dyn std::error::Error>> {
    let client_id = register_public(&h.app).await?;
    let verifier = "v".repeat(50);
    let pending = h
        .state
        .oauth
        .start_authorization(
            AuthorizeParams {
                response_type: "code".to_string(),
                client_id: client_id.clone(),
                redirect_uri: REDIRECT_URI.to_string(),
                code_challenge: Pkce::compute_challenge(&verifier),
                code_challenge_method: "S256".to_string(),
                scope: ParamValue::Text(scope.to_string()),
                state: ParamValue::Text("st".to_string()),
                resource: None,
            },
            Utc::now(),
        )
        .await?;
    Ok((client_id, verifier, pending.request_id))
}

#[tokio::test]
async fn consent_is_given_only_by_the_signed_in_member_never_by_the_request_body() -> TestResult {
    let h = harness();
    let (client_id, verifier, request_id) = open_request(&h, "mcp:read mcp:write").await?;

    // Nobody signed in: the consent screen's calls are refused, and nothing is approved
    // on anybody's behalf (ConsentEndpoint.requireSession / UserMiddleware).
    for path in ["details", "approve", "deny"] {
        let (status, headers, body) = send(
            &h.app,
            Method::POST,
            &format!("/mcp/oauth/consent/{path}"),
            &json_headers(),
            Some(
                json!({"requestId": request_id, "userId": "user-2", "projectId": "proj-1"})
                    .to_string(),
            ),
        )
        .await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "consent/{path}");
        assert_eq!(body["error"], json!("access_denied"));
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
    }

    // A session that does not verify is nobody.
    let (status, _, _) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/consent/approve",
        &with_session("not-a-session-token"),
        Some(json!({"requestId": request_id, "projectId": "proj-1"}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // A blocked member's session is refused too.
    let blocked = session_token(&h, "user-blocked")?;
    h.sessions.block_user("user-blocked");
    let (status, _, _) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/consent/details",
        &with_session(&blocked),
        Some(json!({"requestId": request_id}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // Signed in as user-1: the grant is user-1's, whatever userId the body names.
    let token = session_token(&h, "user-1")?;
    let (status, _, details) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/consent/details",
        &with_session(&token),
        Some(json!({"requestId": request_id}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        details["authorizationRequest"]["clientName"],
        json!("Public")
    );

    let (status, _, approved) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/consent/approve",
        &with_session(&token),
        Some(
            json!({"requestId": request_id, "userId": "user-2", "projectId": "proj-1"}).to_string(),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let code = approved["code"].as_str().ok_or("code")?.to_string();

    let tokens = h
        .state
        .oauth
        .exchange_token(
            TokenEndpointParams::from_parameters(&OAuthParameters::from_value(json!({
                "grant_type": "authorization_code",
                "code": code,
                "redirect_uri": REDIRECT_URI,
                "code_verifier": verifier,
                "client_id": client_id,
            }))),
            None,
            Utc::now(),
        )
        .await?;
    let principal = h
        .state
        .oauth
        .authenticate_access_token(&tokens.access_token, Utc::now())
        .await
        .map_err(|c| format!("{c:?}"))?;
    assert_eq!(principal.user_id, "user-1");

    // The Bearer form of the session (UserMiddleware's fallback) is a session as well.
    let (_, _, second_request) = open_request(&h, "mcp:read").await?;
    let (status, _, denied) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/consent/deny",
        &[
            ("content-type", "application/json".to_string()),
            ("authorization", format!("Bearer {token}")),
        ],
        Some(json!({"requestId": second_request}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert!(denied["redirectUri"]
        .as_str()
        .is_some_and(|u| u.contains("error=access_denied") && u.contains("state=st")));
    let _ = &h.live;
    Ok(())
}

#[tokio::test]
async fn a_server_built_without_a_session_verifier_refuses_every_consent() -> TestResult {
    let state = Arc::new(McpState::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "k"),
        WritePolicy::default(),
    ));
    let app = build_router(state);
    let (status, _, body) = send(
        &app,
        Method::POST,
        "/mcp/oauth/consent/approve",
        &[
            ("content-type", "application/json".to_string()),
            ("cookie", "user-token=anything".to_string()),
        ],
        Some(json!({"requestId": "r", "userId": "u", "projectId": "p"}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], json!("access_denied"));
    Ok(())
}

fn register_body() -> Option<String> {
    Some(
        json!({
            "client_name": "Rate Limited",
            "redirect_uris": [REDIRECT_URI],
            "token_endpoint_auth_method": "none"
        })
        .to_string(),
    )
}

#[tokio::test]
async fn rate_limits_count_the_address_our_proxy_appended_not_one_the_caller_wrote() -> TestResult {
    let h = harness();
    h.state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Register, 2);

    // The caller writes whatever it likes on the left; our proxy appends the real address on
    // the right (ClientIp.ts). A fresh spoofed value per request is not a fresh allowance.
    let mut statuses = Vec::new();
    for spoofed in ["10.9.9.1", "10.9.9.2", "10.9.9.3"] {
        let (status, _, _) = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/register",
            &[
                ("content-type", "application/json".to_string()),
                ("x-forwarded-for", format!("{spoofed}, 198.51.100.7")),
            ],
            register_body(),
        )
        .await?;
        statuses.push(status);
    }
    assert_eq!(
        statuses,
        vec![
            StatusCode::CREATED,
            StatusCode::CREATED,
            StatusCode::TOO_MANY_REQUESTS
        ]
    );

    // Another real client has an allowance of its own, however it is spelled.
    for spelled in ["\"203.0.113.9:51234\"", "[::ffff:203.0.113.9]:443"] {
        let (status, _, _) = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/register",
            &[
                ("content-type", "application/json".to_string()),
                ("x-forwarded-for", format!("198.51.100.7, {spelled}")),
            ],
            register_body(),
        )
        .await?;
        assert_eq!(status, StatusCode::CREATED, "{spelled}");
    }
    Ok(())
}

fn forwarded(values: &[&str]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
    let mut headers = HeaderMap::new();
    for value in values {
        headers.append("x-forwarded-for", value.parse()?);
    }
    Ok(headers)
}

#[test]
fn the_client_address_is_read_from_the_right_hand_end_of_x_forwarded_for() -> TestResult {
    use std::net::IpAddr;
    let peer: Option<IpAddr> = Some("::ffff:192.0.2.1".parse()?);
    let ip = |s: &str| s.parse::<IpAddr>().ok();

    // One trusted proxy (the default): the last entry, whatever the caller put before it.
    assert_eq!(DEFAULT_TRUSTED_PROXY_HOPS, 1);
    let spoofed = forwarded(&["6.6.6.6, 198.51.100.7"])?;
    assert_eq!(resolve_client_ip(&spoofed, peer, 1), ip("198.51.100.7"));
    // Two: one further left.
    assert_eq!(resolve_client_ip(&spoofed, peer, 2), ip("6.6.6.6"));
    // Repeated headers join in wire order.
    let repeated = forwarded(&["6.6.6.6", "203.0.113.4"])?;
    assert_eq!(resolve_client_ip(&repeated, peer, 1), ip("203.0.113.4"));
    // Fewer entries than proxies, no header, or a blank one: only the peer, unwrapped from its
    // IPv4-mapped form. Zero hops ignores the header altogether.
    assert_eq!(resolve_client_ip(&spoofed, peer, 3), ip("192.0.2.1"));
    assert_eq!(
        resolve_client_ip(&HeaderMap::new(), peer, 1),
        ip("192.0.2.1")
    );
    assert_eq!(
        resolve_client_ip(&forwarded(&[" "])?, peer, 1),
        ip("192.0.2.1")
    );
    assert_eq!(resolve_client_ip(&spoofed, peer, 0), ip("192.0.2.1"));
    assert_eq!(resolve_client_ip(&spoofed, None, 0), None);
    // The entry at the trusted position is never skipped for one further left.
    for unplaceable in [
        "1.2.3.4, unknown",
        "1.2.3.4,",
        "1.2.3.4, _hidden",
        "1.2.3.4, []",
    ] {
        assert_eq!(
            resolve_client_ip(&forwarded(&[unplaceable])?, peer, 1),
            None
        );
    }
    let too_long = format!("1.2.3.4, {}", "1".repeat(65));
    assert_eq!(resolve_client_ip(&forwarded(&[&too_long])?, peer, 1), None);
    // The spellings proxies use for one address.
    for (spelled, expected) in [
        (" \"203.0.113.7\" ", "203.0.113.7"),
        ("203.0.113.7:51234", "203.0.113.7"),
        ("[2001:db8::1]:443", "2001:db8::1"),
        ("[2001:DB8::1]", "2001:db8::1"),
        ("::ffff:203.0.113.7", "203.0.113.7"),
        ("2001:db8::1", "2001:db8::1"),
    ] {
        assert_eq!(
            resolve_client_ip(&forwarded(&[spelled])?, None, 1),
            ip(expected),
            "{spelled}"
        );
    }
    // Not an address: a bracketed value with junk after it, or an unbracketed IPv6 "port".
    for junk in [
        "[2001:db8::1]x",
        "[2001:db8::1]:",
        "[2001:db8::1]:44a",
        "2001:db8::1:443:9:9:9:9",
    ] {
        assert_eq!(
            resolve_client_ip(&forwarded(&[junk])?, None, 1),
            None,
            "{junk}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn without_a_trusted_proxy_the_connection_peer_is_the_client() -> TestResult {
    let h = harness();
    let state = Arc::new(
        McpState::with_components(
            Arc::clone(&h.state.catalog),
            Arc::clone(&h.state.oauth),
            WritePolicy::default(),
            Arc::new(InMemoryMcpBackend::new()),
            Arc::new(InMemoryApiKeyVerifier::new()),
        )
        .with_trusted_proxy_hops(0),
    );
    let app = build_router(state);
    h.state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Register, 1);
    let mut statuses = Vec::new();
    for (peer, spoofed) in [
        ("192.0.2.10:4000", "1.1.1.1"),
        ("192.0.2.10:4001", "2.2.2.2"),
        ("192.0.2.11:4000", "1.1.1.1"),
    ] {
        let mut req = Request::builder()
            .method(Method::POST)
            .uri("/mcp/oauth/register")
            .header("content-type", "application/json")
            .header("x-forwarded-for", spoofed)
            .body(Body::from(register_body().unwrap_or_default()))?;
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            peer.parse::<std::net::SocketAddr>()?,
        ));
        statuses.push(app.clone().oneshot(req).await?.status());
    }
    assert_eq!(
        statuses,
        vec![
            StatusCode::CREATED,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::CREATED
        ]
    );

    // A request nobody can place shares one "unknown" allowance with every other such request.
    let app = build_router(Arc::new(McpState::with_components(
        Arc::clone(&h.state.catalog),
        Arc::clone(&h.state.oauth),
        WritePolicy::default(),
        Arc::new(InMemoryMcpBackend::new()),
        Arc::new(InMemoryApiKeyVerifier::new()),
    )));
    let (first, _, _) = send(
        &app,
        Method::POST,
        "/mcp/oauth/register",
        &[
            ("content-type", "application/json".to_string()),
            ("x-forwarded-for", "unknown".to_string()),
        ],
        register_body(),
    )
    .await?;
    let (second, _, _) = send(
        &app,
        Method::POST,
        "/mcp/oauth/register",
        &[("content-type", "application/json".to_string())],
        register_body(),
    )
    .await?;
    assert_eq!(
        (first, second),
        (StatusCode::CREATED, StatusCode::TOO_MANY_REQUESTS)
    );
    Ok(())
}

fn basic(id: &str, secret: &str) -> String {
    use base64::Engine as _;
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"))
    )
}

fn form(pairs: &[(&str, &str)]) -> Option<String> {
    Some(
        pairs
            .iter()
            .map(|(k, v)| {
                format!(
                    "{k}={}",
                    percent_encoding::utf8_percent_encode(v, percent_encoding::NON_ALPHANUMERIC)
                )
            })
            .collect::<Vec<_>>()
            .join("&"),
    )
}

fn form_headers(extra: &[(&'static str, String)]) -> Vec<(&'static str, String)> {
    let mut headers = vec![(
        "content-type",
        "application/x-www-form-urlencoded".to_string(),
    )];
    headers.extend_from_slice(extra);
    headers
}

/// A code issued to `client_id` for user-1 in proj-1, with its verifier.
async fn issue_code(
    h: &Harness,
    client_id: &str,
    scope: &str,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let verifier = format!("verifier-{}", "x".repeat(48));
    let pending = h
        .state
        .oauth
        .start_authorization(
            AuthorizeParams {
                response_type: "code".to_string(),
                client_id: client_id.to_string(),
                redirect_uri: REDIRECT_URI.to_string(),
                code_challenge: Pkce::compute_challenge(&verifier),
                code_challenge_method: "S256".to_string(),
                scope: ParamValue::Text(scope.to_string()),
                state: ParamValue::Absent,
                resource: None,
            },
            Utc::now(),
        )
        .await?;
    let (code, _) = h
        .state
        .oauth
        .approve_consent(&pending.request_id, "user-1", "proj-1", None, Utc::now())
        .await?;
    Ok((code, verifier))
}

async fn register_confidential(
    h: &Harness,
    method: &str,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let (status, _, body) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        Some(
            json!({
                "client_name": "Confidential",
                "redirect_uris": [REDIRECT_URI],
                "token_endpoint_auth_method": method
            })
            .to_string(),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    Ok((
        body["client_id"].as_str().ok_or("client_id")?.to_string(),
        body["client_secret"]
            .as_str()
            .ok_or("client_secret")?
            .to_string(),
    ))
}

const BASIC_CHALLENGE: &str = "Basic realm=\"OneUptime MCP\", charset=\"UTF-8\"";

fn challenge(headers: &HeaderMap) -> Option<&str> {
    headers
        .get(header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
}

#[tokio::test]
async fn a_confidential_client_proves_itself_one_way_and_is_told_when_it_did_not() -> TestResult {
    let h = harness();
    let (basic_id, basic_secret) = register_confidential(&h, "client_secret_basic").await?;
    let (post_id, post_secret) = register_confidential(&h, "client_secret_post").await?;

    // Whichever method it registered, a client may present its secret either way
    // (ClientAuthentication.authenticate reads Basic or the body).
    for (client_id, authorization, body_secret) in [
        (&basic_id, None, Some(basic_secret.as_str())),
        (&post_id, Some(basic(&post_id, &post_secret)), None),
        (
            &basic_id,
            Some(basic(&basic_id, &basic_secret).replacen("Basic", "bAsIc", 1)),
            None,
        ),
    ] {
        let (code, verifier) = issue_code(&h, client_id, "mcp:read").await?;
        let mut pairs = vec![
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("code_verifier", verifier.as_str()),
            ("redirect_uri", REDIRECT_URI),
            ("client_id", client_id.as_str()),
        ];
        if let Some(secret) = body_secret {
            pairs.push(("client_secret", secret));
        }
        let extra: Vec<(&'static str, String)> = authorization
            .into_iter()
            .map(|a| ("authorization", a))
            .collect();
        let (status, headers, body) = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/token",
            &form_headers(&extra),
            form(&pairs),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            headers
                .get(header::CACHE_CONTROL)
                .and_then(|v| v.to_str().ok()),
            Some("no-store")
        );
        assert_eq!(body["token_type"], json!("Bearer"));
    }

    let code = "oumcp_ac_".to_string() + &"A".repeat(43);
    let token_request = |extra: Vec<(&'static str, String)>, pairs: Vec<(&'static str, String)>| {
        let app = h.app.clone();
        let code = code.clone();
        async move {
            let mut all: Vec<(&str, String)> = vec![
                ("grant_type", "authorization_code".to_string()),
                ("code", code),
                ("code_verifier", "v".repeat(50)),
            ];
            all.extend(pairs);
            let borrowed: Vec<(&str, &str)> = all.iter().map(|(k, v)| (*k, v.as_str())).collect();
            send(
                &app,
                Method::POST,
                "/mcp/oauth/token",
                &form_headers(&extra),
                form(&borrowed),
            )
            .await
        }
    };

    // Two ways at once, or two clients named: a malformed request.
    let (status, _, body) = token_request(
        vec![("authorization", basic(&basic_id, &basic_secret))],
        vec![("client_secret", basic_secret.clone())],
    )
    .await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("invalid_request"))
    );
    let (status, _, body) = token_request(
        vec![("authorization", basic(&basic_id, &basic_secret))],
        vec![("client_id", post_id.clone())],
    )
    .await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("invalid_request"))
    );

    // A wrong secret is invalid_client, 401; with the Basic challenge only for a Basic attempt.
    let (status, headers, body) = token_request(
        vec![("authorization", basic(&basic_id, &post_secret))],
        vec![],
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"], json!("invalid_client"));
    assert_eq!(
        body["error_description"],
        json!("Client authentication failed.")
    );
    assert_eq!(challenge(&headers), Some(BASIC_CHALLENGE));
    let (status, headers, body) = token_request(
        vec![],
        vec![
            ("client_id", post_id.clone()),
            ("client_secret", "oumcp_cs_nope".to_string()),
        ],
    )
    .await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::UNAUTHORIZED, json!("invalid_client"))
    );
    assert_eq!(challenge(&headers), None);
    let (status, _, body) = token_request(vec![], vec![("client_id", post_id.clone())]).await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::UNAUTHORIZED, json!("invalid_client"))
    );

    // An unknown client, or none named at all, is invalid_client too.
    let (status, _, body) =
        token_request(vec![], vec![("client_id", "never-registered".to_string())]).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body["error_description"],
        json!("Unknown client. Register the client again, then restart authorization.")
    );
    let (status, headers, body) = token_request(vec![], vec![]).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error_description"], json!("client_id is required."));
    assert_eq!(challenge(&headers), None);
    // A Bearer header here is not client authentication at all.
    let (status, headers, _) = token_request(
        vec![("authorization", "Bearer something".to_string())],
        vec![],
    )
    .await?;
    assert_eq!(
        (status, challenge(&headers)),
        (StatusCode::UNAUTHORIZED, None)
    );

    // A Basic header that is not Basic credentials is refused, not ignored.
    for malformed in [
        "Basic",
        "Basic !!!!",
        "Basic YWJj",
        "Basic OnNlY3JldA==",
        "Basic YQ===",
    ] {
        let (status, headers, body) = token_request(
            vec![("authorization", malformed.to_string())],
            vec![
                ("client_id", basic_id.clone()),
                ("client_secret", basic_secret.clone()),
            ],
        )
        .await?;
        if malformed == "Basic" {
            // No credentials after the scheme: not Basic at all, so the body is used.
            assert_ne!(status, StatusCode::UNAUTHORIZED, "{malformed}");
            continue;
        }
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{malformed}");
        assert_eq!(
            body["error_description"],
            json!("The Authorization header is not valid HTTP Basic client credentials.")
        );
        assert_eq!(challenge(&headers), Some(BASIC_CHALLENGE));
    }
    Ok(())
}

#[test]
fn basic_credentials_are_read_as_node_reads_them() -> TestResult {
    use base64::Engine as _;
    let b64 = |s: &[u8]| base64::engine::general_purpose::STANDARD.encode(s);
    let ok = |header: String| parse_basic_client_auth(&header);
    // Each half is form-encoded: '+' is a space and %XX a byte of UTF-8.
    assert_eq!(
        ok(format!("Basic {}", b64(b"my+client:s%C3%A9cret%3A")))?,
        Some(("my client".to_string(), "sécret:".to_string()))
    );
    // Padding is optional, and a dangling sixth-bit group is dropped, as Buffer.from does.
    let padded = b64(b"id:secret!");
    assert_eq!(
        ok(format!("basic\t{}", padded.trim_end_matches('=')))?,
        Some(("id".to_string(), "secret!".to_string()))
    );
    assert_eq!(
        ok(format!("Basic {}Q", b64(b"id:sec")))?,
        Some(("id".to_string(), "sec".to_string()))
    );
    // Other schemes, or no space after the scheme, are not Basic credentials.
    for other in ["Bearer abc", "Basicabc", "Basi", "Basi\u{e9} abc", ""] {
        assert_eq!(ok(other.to_string())?, None, "{other}");
    }
    // Refused: bad base64, no id, a broken escape, bytes that are not UTF-8.
    for bad in [
        "Basic ".to_string(),
        "Basic ab=c".to_string(),
        format!("Basic {}", b64(b"no-colon")),
        format!("Basic {}", b64(b":secret")),
        format!("Basic {}", b64(b"id:%zz")),
        format!("Basic {}", b64(b"id:%4")),
        format!("Basic {}", b64(b"%E9:secret")),
        format!("Basic {}", b64("id:%\u{e9}".as_bytes())),
    ] {
        let err = parse_basic_client_auth(&bad).err().ok_or("refused")?;
        assert_eq!(
            (err.status, err.code),
            (StatusCode::UNAUTHORIZED, "invalid_client"),
            "{bad}"
        );
        assert_eq!(err.challenge.as_deref(), Some(BASIC_CHALLENGE));
    }
    Ok(())
}

async fn token(
    app: &Router,
    pairs: &[(&str, &str)],
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, _, body) = send(
        app,
        Method::POST,
        "/mcp/oauth/token",
        &form_headers(&[]),
        form(pairs),
    )
    .await?;
    Ok((status, body))
}

async fn register_public(app: &Router) -> Result<String, Box<dyn std::error::Error>> {
    let (status, _, body) = send(
        app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        Some(
            json!({
                "client_name": "Public",
                "redirect_uris": [REDIRECT_URI],
                "token_endpoint_auth_method": "none"
            })
            .to_string(),
        ),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    Ok(body["client_id"].as_str().ok_or("client_id")?.to_string())
}

fn assert_oauth_error(
    (status, body): &(StatusCode, Value),
    expected_status: StatusCode,
    error: &str,
    description: &str,
) {
    assert_eq!(
        (
            *status,
            body["error"].as_str(),
            body["error_description"].as_str()
        ),
        (expected_status, Some(error), Some(description)),
        "{body}"
    );
}

async fn works(h: &Harness, access_token: &Value) -> bool {
    h.state
        .oauth
        .authenticate_access_token(access_token.as_str().unwrap_or_default(), Utc::now())
        .await
        .is_ok()
}

#[tokio::test]
async fn the_token_endpoint_checks_what_it_is_asked_before_who_asks() -> TestResult {
    let h = harness();
    let client = register_public(&h.app).await?;
    let code = format!("oumcp_ac_{}", "A".repeat(43));
    let rt = format!("oumcp_rt_{}", "A".repeat(43));
    let bad = StatusCode::BAD_REQUEST;

    // The grant type and resource are looked at before the client is (TokenEndpoint.handle),
    // and a parameter sent empty is a parameter not sent (OAuthHttp.getString).
    for pairs in [vec![], vec![("grant_type", "")]] {
        assert_oauth_error(
            &token(&h.app, &pairs).await?,
            bad,
            "invalid_request",
            "grant_type is required.",
        );
    }
    assert_oauth_error(
        &token(&h.app, &[("grant_type", "password")]).await?,
        bad,
        "unsupported_grant_type",
        "grant_type must be \"authorization_code\" or \"refresh_token\".",
    );
    assert_oauth_error(
        &token(
            &h.app,
            &[
                ("grant_type", "authorization_code"),
                ("resource", "https://elsewhere.example/mcp"),
            ],
        )
        .await?,
        bad,
        "invalid_target",
        "The resource must be https://mcp.oneuptime.test/mcp.",
    );

    // Then what the grant needs, before anything is looked up.
    for (pairs, description) in [
        (
            vec![("grant_type", "authorization_code"), ("code_verifier", "v")],
            "code is required.",
        ),
        (
            vec![
                ("grant_type", "authorization_code"),
                ("code", code.as_str()),
            ],
            "code_verifier is required: this server requires PKCE.",
        ),
        (
            vec![("grant_type", "refresh_token"), ("refresh_token", "")],
            "refresh_token is required.",
        ),
    ] {
        let mut pairs = pairs;
        pairs.push(("client_id", client.as_str()));
        assert_oauth_error(
            &token(&h.app, &pairs).await?,
            bad,
            "invalid_request",
            description,
        );
    }

    // A code or refresh token that is not one is answered as one that was used up.
    for presented in ["abc", code.as_str()] {
        assert_oauth_error(
            &token(
                &h.app,
                &[
                    ("grant_type", "authorization_code"),
                    ("code", presented),
                    ("code_verifier", &"v".repeat(50)),
                    ("client_id", &client),
                ],
            )
            .await?,
            bad,
            "invalid_grant",
            INVALID_CODE_DESCRIPTION,
        );
    }
    for presented in ["abc", rt.as_str()] {
        assert_oauth_error(
            &token(
                &h.app,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", presented),
                    ("client_id", &client),
                ],
            )
            .await?,
            bad,
            "invalid_grant",
            INVALID_REFRESH_TOKEN_DESCRIPTION,
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_authorization_code_is_spent_once_and_only_by_its_own_client() -> TestResult {
    let h = harness();
    let mine = register_public(&h.app).await?;
    let theirs = register_public(&h.app).await?;
    let exchange = |code: &str, verifier: &str, client: &str, redirect: Option<&str>| {
        let mut pairs: Vec<(String, String)> = vec![
            ("grant_type".into(), "authorization_code".into()),
            ("code".into(), code.into()),
            ("code_verifier".into(), verifier.into()),
            ("client_id".into(), client.into()),
        ];
        if let Some(redirect) = redirect {
            pairs.push(("redirect_uri".into(), redirect.into()));
        }
        let app = h.app.clone();
        async move {
            let borrowed: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            token(&app, &borrowed).await
        }
    };
    let spent = |result: &(StatusCode, Value)| {
        assert_oauth_error(
            result,
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            INVALID_CODE_DESCRIPTION,
        )
    };

    // Another client cannot use the code, nor burn it.
    let (code, verifier) = issue_code(&h, &mine, "mcp:read").await?;
    spent(&exchange(&code, &verifier, &theirs, None).await?);
    // The redirect URI may be left out (OAuth 2.1).
    let (status, tokens) = exchange(&code, &verifier, &mine, None).await?;
    assert_eq!(status, StatusCode::OK, "{tokens}");
    assert_eq!(tokens["scope"], json!("mcp:read"));
    assert_eq!(tokens["expires_in"], json!(ACCESS_TOKEN_TTL_SECS));

    // The spent code from another client: refused, and the holder's tokens are untouched.
    spent(&exchange(&code, &verifier, &theirs, None).await?);
    assert!(works(&h, &tokens["access_token"]).await);
    // From its own client a second time: intercepted or repeated, so what it issued goes.
    spent(&exchange(&code, &verifier, &mine, None).await?);
    assert!(!works(&h, &tokens["access_token"]).await);

    // A code gets one attempt: after a wrong redirect URI or verifier, the right ones fail too.
    let (code, verifier) = issue_code(&h, &mine, "mcp:read").await?;
    spent(&exchange(&code, &verifier, &mine, Some("http://127.0.0.1:9000/other")).await?);
    spent(&exchange(&code, &verifier, &mine, Some(REDIRECT_URI)).await?);
    let (code, verifier) = issue_code(&h, &mine, "mcp:read").await?;
    spent(&exchange(&code, &"w".repeat(50), &mine, None).await?);
    spent(&exchange(&code, &verifier, &mine, None).await?);

    // The redirect URI, when sent, is the one the code was delivered to.
    let (code, verifier) = issue_code(&h, &mine, "mcp:read mcp:write").await?;
    let (status, tokens) = exchange(&code, &verifier, &mine, Some(REDIRECT_URI)).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(tokens["scope"], json!("mcp:read mcp:write"));

    // A code lasts five minutes.
    let (code, verifier) = issue_code(&h, &mine, "mcp:read").await?;
    let late = h
        .state
        .oauth
        .exchange_token(
            TokenEndpointParams::from_parameters(&OAuthParameters::from_value(json!({
                "grant_type": "authorization_code",
                "code": code,
                "code_verifier": verifier,
                "client_id": mine,
            }))),
            None,
            Utc::now() + chrono::Duration::seconds(AUTH_CODE_TTL_SECS + 1),
        )
        .await
        .err()
        .ok_or("expired")?;
    assert_eq!(
        (late.code, late.description.as_str()),
        ("invalid_grant", INVALID_CODE_DESCRIPTION)
    );
    Ok(())
}

/// Answers as the in-memory checker does, but can be told to fail, or to replay a token request
/// while it is being asked (a second request arriving between a request's checks and its writes).
#[derive(Debug)]
struct ScriptedLiveAccess {
    inner: Arc<InMemoryLiveAccessChecker>,
    fail: std::sync::atomic::AtomicBool,
    gone: std::sync::atomic::AtomicBool,
    server: std::sync::OnceLock<std::sync::Weak<McpOAuthServer>>,
    replay: parking_lot::Mutex<Option<Value>>,
}

#[async_trait::async_trait]
impl LiveAccessChecker for ScriptedLiveAccess {
    async fn check_live_access(
        &self,
        user_id: &str,
        project_id: &str,
    ) -> Result<Option<LiveUserAccess>, String> {
        if self.fail.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("the database could not be reached".to_string());
        }
        if self.gone.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(None);
        }
        let replay = self.replay.lock().take();
        let server = self.server.get().and_then(std::sync::Weak::upgrade);
        if let (Some(params), Some(server)) = (replay, server) {
            let params: TokenEndpointParams =
                TokenEndpointParams::from_parameters(&OAuthParameters::from_value(params));
            let replayed = server.exchange_token(params, None, Utc::now()).await;
            assert!(replayed.is_err(), "the replay itself is refused");
        }
        self.inner.check_live_access(user_id, project_id).await
    }
}

fn scripted_harness() -> (Harness, Arc<ScriptedLiveAccess>) {
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    live.upsert("proj-1", member("user-1"));
    let scripted = Arc::new(ScriptedLiveAccess {
        inner: live.clone(),
        fail: Default::default(),
        gone: Default::default(),
        server: Default::default(),
        replay: Default::default(),
    });
    let h = harness_with(live, scripted.clone());
    let _ = scripted.server.set(Arc::downgrade(&h.state.oauth));
    (h, scripted)
}

fn code_params(code: &str, verifier: &str, client: &str) -> Value {
    json!({
        "grant_type": "authorization_code",
        "code": code,
        "code_verifier": verifier,
        "client_id": client,
    })
}

fn refresh_params(refresh_token: &Value, client: &str) -> Value {
    json!({
        "grant_type": "refresh_token",
        "refresh_token": refresh_token,
        "client_id": client,
    })
}

#[tokio::test]
async fn a_member_who_lost_access_before_the_exchange_gets_no_tokens() -> TestResult {
    let (h, scripted) = scripted_harness();
    let client = register_public(&h.app).await?;
    let exchange = |params: Value| {
        let oauth = Arc::clone(&h.state.oauth);
        async move {
            let params = TokenEndpointParams::from_parameters(&OAuthParameters::from_value(params));
            Ok::<_, Box<dyn std::error::Error>>(
                oauth.exchange_token(params, None, Utc::now()).await,
            )
        }
    };

    // Removed from the project between approving and the client collecting its tokens: the
    // code is refused and its grant goes with it (TokenEndpoint asks McpOAuthGrantAccess again).
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    h.live.upsert(
        "proj-1",
        LiveUserAccess {
            is_project_member: false,
            ..member("user-1")
        },
    );
    let refused = exchange(code_params(&code, &verifier, &client)).await?;
    assert_eq!(
        refused.err().map(|e| (e.code, e.description)),
        Some(("invalid_grant", INVALID_CODE_DESCRIPTION.to_string()))
    );
    h.live.upsert("proj-1", member("user-1"));
    assert!(exchange(code_params(&code, &verifier, &client))
        .await?
        .is_err());

    // When the question cannot be answered, that is our fault, and says nothing more.
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    scripted
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, body) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
        ],
    )
    .await?;
    scripted
        .fail
        .store(false, std::sync::atomic::Ordering::SeqCst);
    assert_oauth_error(
        &(status, body),
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "The authorization server encountered an unexpected error.",
    );
    assert!(exchange(code_params(&code, &verifier, &client))
        .await?
        .is_err());

    // The same code presented again while the first exchange is asking: the replay revokes the
    // grant under it, and the first exchange issues nothing either.
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    *scripted.replay.lock() = Some(code_params(&code, &verifier, &client));
    let raced = exchange(code_params(&code, &verifier, &client)).await?;
    assert_eq!(
        raced.err().map(|e| e.code),
        Some("invalid_grant"),
        "a pair for a revoked grant is not an answer"
    );
    Ok(())
}

#[tokio::test]
async fn a_refresh_inside_the_grace_period_gets_its_own_pair_and_a_late_replay_ends_the_grant(
) -> TestResult {
    let h = harness();
    let client = register_public(&h.app).await?;
    let (code, verifier) = issue_code(&h, &client, "mcp:read mcp:write").await?;
    let t0 = Utc::now();
    let at = |params: Value, when: chrono::DateTime<Utc>| {
        let oauth = Arc::clone(&h.state.oauth);
        async move {
            let params = TokenEndpointParams::from_parameters(&OAuthParameters::from_value(params));
            Ok::<_, Box<dyn std::error::Error>>(oauth.exchange_token(params, None, when).await)
        }
    };
    let first = at(code_params(&code, &verifier, &client), t0).await??;
    let rt1 = json!(first.refresh_token);

    let t1 = t0 + chrono::Duration::minutes(5);
    let second = at(refresh_params(&rt1, &client), t1).await??;
    assert_ne!(second.refresh_token, first.refresh_token);
    assert_eq!(second.scope, "mcp:read mcp:write");

    // Thirty seconds on, the old refresh token again: a retry whose answer was lost. It gets a
    // pair of its own, and the pair already issued keeps working.
    let retry = at(
        refresh_params(&rt1, &client),
        t1 + chrono::Duration::seconds(30),
    )
    .await??;
    assert_ne!(retry.refresh_token, second.refresh_token);
    for access in [&second.access_token, &retry.access_token] {
        assert!(works(&h, &json!(access)).await);
    }

    // Half a second past the minute it is a copy somebody kept: the grant ends, for everyone.
    let replay = at(
        refresh_params(&rt1, &client),
        t1 + chrono::Duration::milliseconds(60_500),
    )
    .await?;
    assert_eq!(
        replay.err().map(|e| (e.code, e.description)),
        Some((
            "invalid_grant",
            INVALID_REFRESH_TOKEN_DESCRIPTION.to_string()
        ))
    );
    for access in [&second.access_token, &retry.access_token] {
        assert!(!works(&h, &json!(access)).await);
    }
    assert!(at(refresh_params(&json!(retry.refresh_token), &client), t1)
        .await?
        .is_err());
    Ok(())
}

#[tokio::test]
async fn a_refresh_never_widens_the_grant_and_a_refusal_does_not_spend_the_token() -> TestResult {
    let (h, scripted) = scripted_harness();
    let client = register_public(&h.app).await?;
    let other = register_public(&h.app).await?;
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    let (status, tokens) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
        ],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let rt = tokens["refresh_token"]
        .as_str()
        .ok_or("refresh_token")?
        .to_string();
    let refresh = |scope: Option<&str>, client: &str| {
        let mut pairs: Vec<(String, String)> = vec![
            ("grant_type".into(), "refresh_token".into()),
            ("refresh_token".into(), rt.clone()),
            ("client_id".into(), client.into()),
        ];
        if let Some(scope) = scope {
            pairs.push(("scope".into(), scope.into()));
        }
        let app = h.app.clone();
        async move {
            let borrowed: Vec<(&str, &str)> = pairs
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            token(&app, &borrowed).await
        }
    };

    // More than it was issued with is refused; so is a scope that is not a scope list.
    let wider = "A refresh token cannot be exchanged for more access than it was issued with. Start authorization again to request more.";
    for scope in ["mcp:write", "mcp:read offline_access"] {
        assert_oauth_error(
            &refresh(Some(scope), &client).await?,
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            wider,
        );
    }
    for scope in ["mcp:read  mcp:read", "mcp:read\tmcp:write", "mcp:\"read"] {
        assert_oauth_error(
            &refresh(Some(scope), &client).await?,
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "scope must be a space-delimited list of scope names.",
        );
    }
    // A scope sent twice is no one list (`assertScopeNotWidened` reads it as it came).
    let twice = [
        ("grant_type", "refresh_token"),
        ("refresh_token", rt.as_str()),
        ("client_id", client.as_str()),
        ("scope", "mcp:read"),
        ("scope", "mcp:read"),
    ];
    assert_oauth_error(
        &token(&h.app, &twice).await?,
        StatusCode::BAD_REQUEST,
        "invalid_scope",
        "scope must be a space-delimited list of scope names.",
    );
    // Another client's request is refused without spending it.
    assert_oauth_error(
        &refresh(None, &other).await?,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
        INVALID_REFRESH_TOKEN_DESCRIPTION,
    );
    // A member who lost access is refused - and the token is not spent by the refusal, nor by
    // a question that could not be answered.
    h.live.upsert(
        "proj-1",
        LiveUserAccess {
            sso_fresh: false,
            ..member("user-1")
        },
    );
    assert_oauth_error(
        &refresh(None, &client).await?,
        StatusCode::BAD_REQUEST,
        "invalid_grant",
        INVALID_REFRESH_TOKEN_DESCRIPTION,
    );
    h.live.upsert("proj-1", member("user-1"));
    scripted
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        refresh(None, &client).await?.0,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    scripted
        .fail
        .store(false, std::sync::atomic::Ordering::SeqCst);

    // The same or narrower access, with scopes this server does not issue ignored: fine.
    let (status, body) = refresh(Some("mcp:read something:else"), &client).await?;
    assert_eq!(
        (status, body["scope"].clone()),
        (StatusCode::OK, json!("mcp:read"))
    );

    // A refresh token presented again past the grace period while a refresh is asking about
    // the member revokes the grant under it, and that refresh issues nothing.
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    let first = h
        .state
        .oauth
        .exchange_token(
            TokenEndpointParams::from_parameters(&OAuthParameters::from_value(code_params(
                &code, &verifier, &client,
            ))),
            None,
            Utc::now(),
        )
        .await?;
    let rt1 = json!(first.refresh_token);
    let rotated_at = Utc::now() - chrono::Duration::minutes(5);
    h.state
        .oauth
        .exchange_token(
            TokenEndpointParams::from_parameters(&OAuthParameters::from_value(refresh_params(
                &rt1, &client,
            ))),
            None,
            rotated_at,
        )
        .await?;
    *scripted.replay.lock() = Some(refresh_params(&rt1, &client));
    let raced = h
        .state
        .oauth
        .exchange_token(
            TokenEndpointParams::from_parameters(&OAuthParameters::from_value(refresh_params(
                &rt1, &client,
            ))),
            None,
            rotated_at + chrono::Duration::seconds(10),
        )
        .await;
    assert_eq!(raced.err().map(|e| e.code), Some("invalid_grant"));

    // A refresh token lasts thirty days, and is let go a day after that.
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    let fresh = h
        .state
        .oauth
        .exchange_token(
            TokenEndpointParams::from_parameters(&OAuthParameters::from_value(code_params(
                &code, &verifier, &client,
            ))),
            None,
            Utc::now(),
        )
        .await?;
    for days_later in [31, 32, 33] {
        let expired =
            h.state
                .oauth
                .exchange_token(
                    TokenEndpointParams::from_parameters(&OAuthParameters::from_value(
                        refresh_params(&json!(fresh.refresh_token), &client),
                    )),
                    None,
                    Utc::now() + chrono::Duration::days(days_later),
                )
                .await;
        assert_eq!(
            expired.err().map(|e| e.description),
            Some(INVALID_REFRESH_TOKEN_DESCRIPTION.to_string())
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_client_revokes_only_what_was_issued_to_it_and_is_told_nothing_more() -> TestResult {
    let h = harness();
    let mine = register_public(&h.app).await?;
    let theirs = register_public(&h.app).await?;
    let revoke = |pairs: Vec<(&'static str, String)>, extra: Vec<(&'static str, String)>| {
        let app = h.app.clone();
        async move {
            let borrowed: Vec<(&str, &str)> = pairs.iter().map(|(k, v)| (*k, v.as_str())).collect();
            send(
                &app,
                Method::POST,
                "/mcp/oauth/revoke",
                &form_headers(&extra),
                form(&borrowed),
            )
            .await
        }
    };
    let (code, verifier) = issue_code(&h, &mine, "mcp:read").await?;
    let (status, tokens) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &mine),
        ],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let refresh_token = tokens["refresh_token"].as_str().ok_or("rt")?.to_string();
    let access_token = tokens["access_token"].as_str().ok_or("at")?.to_string();

    // Who is asking comes first (RevocationEndpoint authenticates the client), then what.
    let (status, _, body) = revoke(vec![("token", refresh_token.clone())], vec![]).await?;
    assert_oauth_error(
        &(status, body),
        StatusCode::UNAUTHORIZED,
        "invalid_client",
        "client_id is required.",
    );
    let (status, _, body) = revoke(vec![("client_id", mine.clone())], vec![]).await?;
    assert_oauth_error(
        &(status, body),
        StatusCode::BAD_REQUEST,
        "invalid_request",
        "token is required.",
    );

    // Another client's token is left alone, and the answer is the same 200 `{}` (RFC 7009).
    let (status, headers, body) = revoke(
        vec![
            ("client_id", theirs.clone()),
            ("token", refresh_token.clone()),
        ],
        vec![],
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert!(works(&h, &json!(access_token)).await);

    // An authorization code is not a token this endpoint revokes, nor is a stranger's string.
    let (pending_code, pending_verifier) = issue_code(&h, &mine, "mcp:read").await?;
    for not_a_token in [pending_code.clone(), "whatever".to_string()] {
        let (status, _, body) = revoke(
            vec![("client_id", mine.clone()), ("token", not_a_token)],
            vec![],
        )
        .await?;
        assert_eq!((status, body), (StatusCode::OK, json!({})));
    }
    let (status, _) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &pending_code),
            ("code_verifier", &pending_verifier),
            ("client_id", &mine),
        ],
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    // Its own access token ends the whole connection.
    let (status, _, body) = revoke(
        vec![("client_id", mine.clone()), ("token", access_token.clone())],
        vec![],
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
    assert!(!works(&h, &json!(access_token)).await);
    let (status, body) = token(
        &h.app,
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", &refresh_token),
            ("client_id", &mine),
        ],
    )
    .await?;
    assert_oauth_error(
        &(status, body),
        StatusCode::BAD_REQUEST,
        "invalid_grant",
        INVALID_REFRESH_TOKEN_DESCRIPTION,
    );

    // A confidential client proves itself here as at the token endpoint.
    let (id, secret) = register_confidential(&h, "client_secret_basic").await?;
    let (status, headers, body) = revoke(
        vec![("token", refresh_token.clone())],
        vec![("authorization", basic(&id, &format!("{secret}x")))],
    )
    .await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::UNAUTHORIZED, json!("invalid_client"))
    );
    assert_eq!(challenge(&headers), Some(BASIC_CHALLENGE));
    let (status, _, body) = revoke(
        vec![("token", refresh_token)],
        vec![("authorization", basic(&id, &secret))],
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({})));
    Ok(())
}

async fn register(
    app: &Router,
    body: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, headers, body) = send(
        app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        Some(body.to_string()),
    )
    .await?;
    assert_eq!(
        headers
            .get(header::CACHE_CONTROL)
            .and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    Ok((status, body))
}

#[tokio::test]
async fn a_registration_is_read_as_rfc_7591_and_node_read_it() -> TestResult {
    let h = harness();
    let before = Utc::now().timestamp();

    // An omitted token_endpoint_auth_method means client_secret_basic (RFC 7591 section 2), so
    // the client is issued a secret that does not expire; the name defaults; the response says
    // what was registered, including the one flow this server offers.
    let (status, body) = register(
        &h.app,
        &json!({"redirect_uris": [REDIRECT_URI]}).to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert!(uuid::Uuid::parse_str(body["client_id"].as_str().unwrap_or_default()).is_ok());
    assert!(body["client_id_issued_at"]
        .as_i64()
        .is_some_and(|t| t >= before));
    assert_eq!(body["client_name"], json!("MCP Client"));
    assert_eq!(
        body["token_endpoint_auth_method"],
        json!("client_secret_basic")
    );
    assert!(body["client_secret"]
        .as_str()
        .is_some_and(|s| s.starts_with("oumcp_cs_")));
    assert_eq!(body["client_secret_expires_at"], json!(0));
    assert_eq!(
        body["grant_types"],
        json!(["authorization_code", "refresh_token"])
    );
    assert_eq!(body["response_types"], json!(["code"]));
    assert!(body.get("client_uri").is_none());

    // A public client gets no secret. Its name is cleaned for a person to read; its home page
    // is kept only as a normalised https address; repeated redirect URIs collapse; private
    // schemes and loopback http are fine.
    let messy = format!(
        "  Cursor\u{202e}\u{0007}\t IDE \u{200b} {}  ",
        "x".repeat(150)
    );
    let (status, body) = register(
        &h.app,
        &json!({
            "client_name": messy,
            "client_uri": "https://Cursor.example/about",
            "redirect_uris": [
                "cursor://anysphere.cursor-retrieval/oauth/callback",
                "com.example.app:/oauth2redirect",
                "http://[::1]:33418/callback",
                "http://localhost/cb",
                "http://localhost/cb",
            ],
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        })
        .to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let name = body["client_name"].as_str().unwrap_or_default();
    assert!(name.starts_with("Cursor IDE xxxx"), "{name}");
    assert_eq!(name.chars().count(), 100, "MAX_CLIENT_NAME_LENGTH");
    assert_eq!(body["client_uri"], json!("https://cursor.example/about"));
    assert_eq!(body["redirect_uris"].as_array().map(Vec::len), Some(4));
    assert!(body.get("client_secret").is_none() && body.get("client_secret_expires_at").is_none());
    for (client_name, expected) in [
        (json!(42), "MCP Client"),
        (json!(" \u{200b}\u{feff} "), "MCP Client"),
        (json!("Claude"), "Claude"),
    ] {
        let (_, body) = register(
            &h.app,
            &json!({"client_name": client_name, "redirect_uris": [REDIRECT_URI]}).to_string(),
        )
        .await?;
        assert_eq!(body["client_name"], json!(expected));
    }
    for client_uri in [
        json!("http://cursor.example"),
        json!("https://user:pw@cursor.example"),
        json!(format!("https://cursor.example/{}", "a".repeat(500))),
        json!("not a url"),
        json!(7),
    ] {
        let (_, body) = register(
            &h.app,
            &json!({"client_uri": client_uri, "redirect_uris": [REDIRECT_URI]}).to_string(),
        )
        .await?;
        assert!(body.get("client_uri").is_none(), "{client_uri}");
    }

    // What is refused, and in what words (ClientMetadata.ts, RedirectUri.ts).
    let refused =
        |error: &'static str, description: String| (StatusCode::BAD_REQUEST, error, description);
    let long_uri = format!("https://example.com/{}", "a".repeat(1010));
    let eleven: Vec<String> = (0..11)
        .map(|i| format!("https://example.com/{i}"))
        .collect();
    for (body, expected) in [
        (json!([1, 2]), refused("invalid_client_metadata", "Client metadata must be a JSON object.".into())),
        (json!({}), refused("invalid_redirect_uri", "redirect_uris is required and must list at least one redirect URI.".into())),
        (json!({"redirect_uris": []}), refused("invalid_redirect_uri", "redirect_uris is required and must list at least one redirect URI.".into())),
        (json!({"redirect_uris": eleven}), refused("invalid_redirect_uri", "A client can register at most 10 redirect URIs.".into())),
        (json!({"redirect_uris": [7]}), refused("invalid_redirect_uri", "A redirect URI must be a non-empty string.".into())),
        (json!({"redirect_uris": [long_uri]}), refused("invalid_redirect_uri", "A redirect URI cannot be longer than 1024 characters.".into())),
        (json!({"redirect_uris": ["https://exa mple.com/cb"]}), refused("invalid_redirect_uri", "A redirect URI must contain only printable ASCII characters and no spaces.".into())),
        (json!({"redirect_uris": ["https://example.com/cb#frag"]}), refused("invalid_redirect_uri", "A redirect URI must not contain a fragment.".into())),
        (json!({"redirect_uris": ["/relative/cb"]}), refused("invalid_redirect_uri", "A redirect URI must be an absolute URI.".into())),
        (json!({"redirect_uris": ["javascript:alert(1)"]}), refused("invalid_redirect_uri", "A redirect URI cannot use the javascript: scheme.".into())),
        (json!({"redirect_uris": ["wss://example.com/cb"]}), refused("invalid_redirect_uri", "A redirect URI cannot use the wss: scheme.".into())),
        (json!({"redirect_uris": ["https://user:pw@example.com/cb"]}), refused("invalid_redirect_uri", "A redirect URI must not contain credentials.".into())),
        (json!({"redirect_uris": ["http://example.com/cb"]}), refused("invalid_redirect_uri", "A redirect URI must use https, unless it points at this machine (localhost, 127.0.0.1 or [::1]).".into())),
        (json!({"redirect_uris": [REDIRECT_URI], "grant_types": ["client_credentials"]}), refused("invalid_client_metadata", "grant_types must include \"authorization_code\"; it is the only flow this server offers.".into())),
        (json!({"redirect_uris": [REDIRECT_URI], "grant_types": "authorization_code"}), refused("invalid_client_metadata", "grant_types must include \"authorization_code\"; it is the only flow this server offers.".into())),
        (json!({"redirect_uris": [REDIRECT_URI], "response_types": ["token"]}), refused("invalid_client_metadata", "response_types must include \"code\"; it is the only response type this server offers.".into())),
        (json!({"redirect_uris": [REDIRECT_URI], "token_endpoint_auth_method": "private_key_jwt"}), refused("invalid_client_metadata", "token_endpoint_auth_method must be one of: none, client_secret_post, client_secret_basic.".into())),
    ] {
        let (status, response) = register(&h.app, &body.to_string()).await?;
        assert_eq!(
            (status, response["error"].as_str().unwrap_or_default(), response["error_description"].as_str().unwrap_or_default().to_string()),
            (expected.0, expected.1, expected.2.clone()),
            "{body}"
        );
    }
    // A body that is no JSON never reaches the endpoint: Node's StartServer refuses it first.
    let (status, _, response) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        Some("{not json".to_string()),
    )
    .await?;
    assert_eq!(
        (status, response["error"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!(BodyRefusal::InvalidJson.message())
        )
    );
    // A null method is an omitted one.
    let (_, body) = register(
        &h.app,
        &json!({"redirect_uris": [REDIRECT_URI], "token_endpoint_auth_method": null}).to_string(),
    )
    .await?;
    assert_eq!(
        body["token_endpoint_auth_method"],
        json!("client_secret_basic")
    );
    Ok(())
}

#[derive(Debug)]
struct FakeDns;

#[async_trait::async_trait]
impl CimdDnsLookup for FakeDns {
    async fn resolve(&self, host: &str, _port: u16) -> Result<Vec<std::net::IpAddr>, String> {
        match host {
            "cimd.test" | "evil.test" => Ok(vec![std::net::Ipv4Addr::LOCALHOST.into()]),
            _ => Err(format!("{host} does not resolve")),
        }
    }
}

/// A client's web server, serving metadata documents (each naming the URL it is served at).
async fn fake_cimd_server(
) -> Result<(String, Arc<std::sync::atomic::AtomicU32>), Box<dyn std::error::Error>> {
    use axum::response::IntoResponse as _;
    use std::future::IntoFuture as _;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://cimd.test:{}", listener.local_addr()?.port());
    let hits = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let (served_base, served_hits) = (base.clone(), Arc::clone(&hits));
    let app = Router::new().route(
        "/{name}",
        axum::routing::get(
            move |axum::extract::Path(name): axum::extract::Path<String>| {
                served_hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let me = format!("{served_base}/{name}");
                let document = |extra: Value| {
                    let mut doc =
                        json!({"client_id": me, "redirect_uris": ["https://client.example/cb"]});
                    if let (Some(doc), Some(extra)) = (doc.as_object_mut(), extra.as_object()) {
                        doc.extend(extra.clone());
                    }
                    axum::Json(doc)
                };
                let response = match name.as_str() {
                    // ChatGPT's own document: prefers a method this server does not offer.
                    "chatgpt.json" => document(json!({
                        "client_name": "ChatGPT",
                        "token_endpoint_auth_method": "private_key_jwt",
                        "token_endpoint_auth_methods_supported": ["none", "private_key_jwt"],
                    }))
                    .into_response(),
                    "nameless.json" => (
                        [(header::CACHE_CONTROL, "public, max-age = 600")],
                        document(json!({})),
                    )
                        .into_response(),
                    "secret.json" => document(json!({"client_secret": "s3cret"})).into_response(),
                    "basic.json" => {
                        document(json!({"token_endpoint_auth_method": "client_secret_basic"}))
                            .into_response()
                    }
                    "created.json" => (StatusCode::CREATED, document(json!({}))).into_response(),
                    "text.json" => "this is not json".into_response(),
                    "elsewhere.json" => axum::Json(json!({
                        "client_id": "https://elsewhere.example/client.json",
                        "redirect_uris": ["https://client.example/cb"],
                    }))
                    .into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                };
                async move { response }
            },
        ),
    );
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((base, hits))
}

fn test_cimd() -> CimdResolver {
    CimdResolver::new().with_test_transport(
        Arc::new(FakeDns),
        vec![ou_http_kit::AllowlistEntry::ExactHost(
            "cimd.test".to_string(),
        )],
        true,
    )
}

#[tokio::test]
async fn a_metadata_document_is_read_as_node_reads_it() -> TestResult {
    let (base, hits) = fake_cimd_server().await?;
    let cimd = test_cimd();
    let hits_now = || hits.load(std::sync::atomic::Ordering::SeqCst);

    // A list of supported methods with "none" in it is enough (ChatGPT); a document without a
    // name gets the generic one, and is trusted for a while.
    let chatgpt = cimd.resolve(&format!("{base}/chatgpt.json")).await?;
    assert_eq!(
        (
            chatgpt.client_name.as_str(),
            chatgpt.token_endpoint_auth_method,
            chatgpt.is_cimd
        ),
        ("ChatGPT", ClientAuthMethod::None, true)
    );
    let nameless = cimd.resolve(&format!("{base}/nameless.json")).await?;
    assert_eq!(nameless.client_name, "MCP Client");
    let fetched = hits_now();
    cimd.resolve(&format!("{base}/nameless.json")).await?;
    assert_eq!(hits_now(), fetched);

    // Documents that are there but unusable: invalid_client_metadata.
    for (name, description) in [
        ("secret.json", "A client metadata document must not contain a client secret."),
        ("basic.json", "A client identified by a metadata document must use token_endpoint_auth_method \"none\"."),
        ("text.json", "Client metadata must be a JSON object."),
        ("elsewhere.json", "The client metadata document's client_id does not match the URL it was fetched from."),
    ] {
        let err = cimd.resolve(&format!("{base}/{name}")).await.err().ok_or(name)?;
        assert_eq!(
            (err.status, err.code, err.description.as_str()),
            (StatusCode::BAD_REQUEST, "invalid_client_metadata", description),
            "{name}"
        );
    }

    // Documents that could not be read: temporarily_unavailable, saying nothing about why
    // beyond the status - and asked again only after a minute.
    for (url, description) in [
        (
            format!("{base}/missing.json"),
            "The client metadata document could not be retrieved (HTTP 404).",
        ),
        (
            format!("{base}/created.json"),
            "The client metadata document could not be retrieved (HTTP 201).",
        ),
        (
            "http://nowhere.test/client.json".to_string(),
            "The client metadata document could not be retrieved.",
        ),
        (
            base.replace("cimd.test", "evil.test") + "/chatgpt.json",
            "The client metadata document could not be retrieved.",
        ),
        (
            "http://[::1/client.json".to_string(),
            "The client metadata document could not be retrieved.",
        ),
    ] {
        let err = cimd.resolve(&url).await.err().ok_or("refused")?;
        assert_eq!(
            (err.status, err.code, err.description.as_str()),
            (
                StatusCode::SERVICE_UNAVAILABLE,
                "temporarily_unavailable",
                description
            ),
            "{url}"
        );
    }
    let fetched = hits_now();
    assert!(cimd.resolve(&format!("{base}/missing.json")).await.is_err());
    assert_eq!(hits_now(), fetched);
    Ok(())
}

#[tokio::test]
async fn the_token_endpoint_keeps_a_documents_own_failure() -> TestResult {
    let (base, _) = fake_cimd_server().await?;
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    let h = build_harness(live.clone(), live, test_cimd());
    let request = |client_id: String| {
        let app = h.app.clone();
        async move {
            token(
                &app,
                &[
                    ("grant_type", "refresh_token"),
                    ("refresh_token", "oumcp_rt_x"),
                    ("client_id", &client_id),
                ],
            )
            .await
        }
    };
    // A document that cannot be read right now is the server's trouble, not a verdict on the
    // client: clients forget their registration on invalid_client, so it is not said.
    let (status, body) = request(format!("{base}/missing.json")).await?;
    assert_eq!(
        (status, body["error"].clone()),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!("temporarily_unavailable")
        )
    );
    // A document that is there but wrong is the client's.
    let (status, body) = request(format!("{base}/secret.json")).await?;
    assert_oauth_error(
        &(status, body),
        StatusCode::UNAUTHORIZED,
        "invalid_client",
        "A client metadata document must not contain a client secret.",
    );
    // A good one authenticates (and the refresh token is then simply no good).
    let (status, body) = request(format!("{base}/chatgpt.json")).await?;
    assert_oauth_error(
        &(status, body),
        StatusCode::BAD_REQUEST,
        "invalid_grant",
        INVALID_REFRESH_TOKEN_DESCRIPTION,
    );
    Ok(())
}

fn authorize_params(
    client_id: &str,
    redirect_uri: &str,
    resource: Option<&str>,
) -> AuthorizeParams {
    AuthorizeParams {
        response_type: "code".to_string(),
        client_id: client_id.to_string(),
        redirect_uri: redirect_uri.to_string(),
        code_challenge: Pkce::compute_challenge(&"v".repeat(50)),
        code_challenge_method: "S256".to_string(),
        scope: ParamValue::Text("mcp:read".to_string()),
        state: ParamValue::Absent,
        resource: resource.map(str::to_string),
    }
}

#[tokio::test]
async fn the_resource_indicator_is_compared_as_a_url() -> TestResult {
    let h = harness();
    let client = register_public(&h.app).await?;
    let authorize = |resource: &str| {
        let oauth = Arc::clone(&h.state.oauth);
        let params = authorize_params(&client, REDIRECT_URI, Some(resource));
        async move { oauth.start_authorization(params, Utc::now()).await }
    };
    // Spellings of this server that point where it points (McpOAuthConfig.isThisResource).
    for same in [
        "https://mcp.oneuptime.test/mcp",
        "https://mcp.oneuptime.test/mcp/",
        "HTTPS://MCP.OneUptime.Test:443/mcp",
    ] {
        assert!(authorize(same).await.is_ok(), "{same}");
    }
    // Anywhere else, or anything a resource identifier may not carry.
    for other in [
        "https://mcp.oneuptime.test/mcp?tenant=1",
        "https://mcp.oneuptime.test/mcp?",
        "https://mcp.oneuptime.test/mcp#",
        "https://user:pw@mcp.oneuptime.test/mcp",
        "https://mcp.oneuptime.test/mcp/v2",
        "https://mcp.oneuptime.test/MCP",
        "https://mcp.oneuptime.test:8443/mcp",
        "http://mcp.oneuptime.test/mcp",
        "https://evil.example/mcp",
        "mcp",
    ] {
        let err = authorize(other).await.err().ok_or(other)?;
        assert_eq!(
            (err.code, err.description.as_str()),
            (
                "invalid_target",
                "The resource must be https://mcp.oneuptime.test/mcp."
            ),
            "{other}"
        );
    }

    // The token endpoint reads it the same way.
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    let (status, body) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
            ("resource", "https://MCP.oneuptime.test/mcp/"),
        ],
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn a_loopback_redirect_uri_matches_on_any_port_and_nothing_else_is_relaxed() -> TestResult {
    let h = harness();
    let (status, body) = register(
        &h.app,
        &json!({
            "redirect_uris": [
                "http://127.0.0.1/callback",
                "http://localhost:8080/cb?app=1",
                "https://client.example:8443/cb",
                "cursor://anysphere/callback",
            ],
            "token_endpoint_auth_method": "none",
        })
        .to_string(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let client = body["client_id"].as_str().ok_or("client_id")?.to_string();
    let authorize = |redirect_uri: &str| {
        let oauth = Arc::clone(&h.state.oauth);
        let params = authorize_params(&client, redirect_uri, None);
        async move { oauth.start_authorization(params, Utc::now()).await }
    };

    // A native client learns its port when it starts listening (RFC 8252 section 7.3).
    for accepted in [
        "http://127.0.0.1:53682/callback",
        "http://127.0.0.1/callback",
        "http://localhost:9999/cb?app=1",
        "http://localhost/cb?app=1",
        "https://client.example:8443/cb",
        "cursor://anysphere/callback",
    ] {
        let pending = authorize(accepted).await?;
        // The code goes where the request said, port and all.
        assert_eq!(pending.redirect_uri, accepted);
    }
    // Only the port is relaxed, and only for loopback.
    for refused in [
        "http://localhost:53682/callback",
        "http://127.0.0.1:53682/other",
        "http://127.0.0.1:53682/callback?x=1",
        "https://127.0.0.1:53682/callback",
        "http://user@127.0.0.1:53682/callback",
        "http://127.0.0.1:53682/callback#frag",
        "http://127.0.0.1:5368 2/callback",
        "http://localhost:9999/cb?app=2",
        "https://client.example:9443/cb",
        "cursor://anysphere/other",
        "127.0.0.1/callback",
    ] {
        let err = authorize(refused).await.err().ok_or(refused)?;
        assert_eq!(err.code, "invalid_redirect_uri", "{refused}");
    }
    Ok(())
}

/// A counter store that reads but cannot write, or cannot be reached at all.
struct BrokenCache {
    reads: bool,
}

#[async_trait::async_trait]
impl CacheBackend for BrokenCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
        if self.reads {
            Ok(None)
        } else {
            Err(ou_cache::CacheError::Backend("offline".to_string()))
        }
    }
    async fn set(
        &self,
        _key: &str,
        _value: String,
        _ttl: std::time::Duration,
    ) -> Result<(), ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("offline".to_string()))
    }
    async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
        Err(ou_cache::CacheError::Backend("offline".to_string()))
    }
}

fn retry_after(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .parse()
        .ok()
}

#[tokio::test]
async fn a_rate_limited_request_is_refused_in_its_endpoints_own_words() -> TestResult {
    let h = harness();
    let limiter = &h.state.oauth.rate_limiter;
    for bucket in [
        McpRateLimitBucket::Register,
        McpRateLimitBucket::Token,
        McpRateLimitBucket::Revoke,
        McpRateLimitBucket::Authorize,
        McpRateLimitBucket::Consent,
        McpRateLimitBucket::McpRequest,
    ] {
        limiter.set_limit_override(bucket, 0);
    }
    let too_many = json!({
        "error": "too_many_requests",
        "error_description": "Too many requests. Please try again later."
    });

    // The back channel answers an OAuth error (rejectAsOAuthError), never to be stored, with
    // the seconds left in the window.
    for (uri, content_type, body) in [
        ("/mcp/oauth/register", "application/json", ""),
        ("/mcp/oauth/token", "application/x-www-form-urlencoded", ""),
        ("/mcp/oauth/revoke", "application/x-www-form-urlencoded", ""),
        // The consent endpoints answer the OAuth format too, until Node's consent API is ported.
        (
            "/mcp/oauth/consent/details",
            "application/json",
            r#"{"requestId":"r"}"#,
        ),
    ] {
        let (status, headers, body) = send(
            &h.app,
            Method::POST,
            uri,
            &[("content-type", content_type.to_string())],
            Some(body.to_string()),
        )
        .await?;
        assert_eq!(
            (status, &body),
            (StatusCode::TOO_MANY_REQUESTS, &too_many),
            "{uri}"
        );
        assert!(
            retry_after(&headers).is_some_and(|s| (1..=900).contains(&s)),
            "{uri}"
        );
        assert_eq!(headers.get(header::CACHE_CONTROL).ok_or(uri)?, "no-store");
    }

    // An authorization request is a browser navigation: a short plain-text page.
    let (status, headers, body) = send(
        &h.app,
        Method::GET,
        "/mcp/oauth/authorize?response_type=code",
        &[],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body, json!("Too many requests. Please try again later."));
    assert!(headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/plain")));
    assert_eq!(headers.get(header::CACHE_CONTROL).ok_or("cc")?, "no-store");
    assert!(retry_after(&headers).is_some());

    // A JSON-RPC request gets a JSON-RPC error, counted before anything about it is read.
    let (status, headers, body) = send(
        &h.app,
        Method::POST,
        "/mcp",
        &[("accept", "text/html".to_string())],
        Some("not json".to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        body,
        json!({
            "jsonrpc": "2.0",
            "error": { "code": -32000, "message": "Too many MCP requests. Please try again later." },
            "id": null
        })
    );
    assert!(retry_after(&headers).is_some());
    Ok(())
}

#[tokio::test]
async fn one_credential_is_counted_wherever_it_comes_from() -> TestResult {
    // MCP_REQUEST_RATE_LIMIT_PER_KEY_PER_WINDOW=1
    let h = harness_counting_with(McpRateLimiter::with_store(
        Arc::new(InMemoryRateLimitStore::new()),
        McpOAuthRateLimitConfig {
            mcp_request_window_seconds: 900,
            mcp_request_per_ip: 3000,
            mcp_request_per_key: 1,
        },
    ));
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    let mut statuses = Vec::new();
    // The same key, from three addresses and in three spellings (resolveCredentialKey).
    for (address, name, value) in [
        ("198.51.100.1", "x-api-key", "key-1"),
        ("198.51.100.2", "authorization", "BEARER  key-1"),
        ("198.51.100.3", "apikey", "key-1"),
    ] {
        let (status, _, _) = send(
            &h.app,
            Method::POST,
            "/mcp",
            &[
                ("content-type", "application/json".to_string()),
                ("accept", "application/json, text/event-stream".to_string()),
                ("x-forwarded-for", address.to_string()),
                (name, value.to_string()),
            ],
            Some(ping.clone()),
        )
        .await?;
        statuses.push(status);
    }
    assert_eq!(
        statuses,
        [
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::TOO_MANY_REQUESTS
        ]
    );

    // A different credential, or none, has its own allowance; a header that is not Bearer
    // counts as itself.
    for (name, value) in [("x-api-key", "key-2"), ("authorization", "Token key-1")] {
        let (status, _, body) = send(
            &h.app,
            Method::POST,
            "/mcp",
            &[
                ("content-type", "application/json".to_string()),
                ("accept", "application/json, text/event-stream".to_string()),
                (name, value.to_string()),
            ],
            Some(ping.clone()),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{value}: {body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_request_over_its_address_limit_still_counts_against_its_credential() -> TestResult {
    // One pass counts both, the credential's counter first (ClientRateLimitCounter.count).
    let h = harness_counting_with(McpRateLimiter::with_store(
        Arc::new(InMemoryRateLimitStore::new()),
        McpOAuthRateLimitConfig {
            mcp_request_window_seconds: 900,
            mcp_request_per_ip: 1,
            mcp_request_per_key: 2,
        },
    ));
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"}).to_string();
    let mut statuses = Vec::new();
    for address in ["198.51.100.1", "198.51.100.1", "198.51.100.2"] {
        let (status, _, _) = send(
            &h.app,
            Method::POST,
            "/mcp",
            &[
                ("content-type", "application/json".to_string()),
                ("accept", "application/json, text/event-stream".to_string()),
                ("x-forwarded-for", address.to_string()),
                ("x-api-key", "key-1".to_string()),
            ],
            Some(ping.clone()),
        )
        .await?;
        statuses.push(status);
    }
    assert_eq!(
        statuses,
        [
            StatusCode::OK,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::TOO_MANY_REQUESTS
        ]
    );
    Ok(())
}

#[tokio::test]
async fn registration_is_refused_when_nothing_can_count_it() -> TestResult {
    // "Temporarily unavailable", which is the truth, with no Retry-After (McpOAuthRateLimit:
    // registration is the one anonymous write, so it fails closed).
    let config = McpOAuthConfig::new("https", "mcp.oneuptime.test", "secret");
    let oauth = Arc::new(McpOAuthServer::new(
        config,
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(Arc::new(BrokenCache { reads: false }))),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(InMemoryMcpBackend::new()),
        Arc::new(InMemoryApiKeyVerifier::new()),
    ));
    let app = build_router(state);
    let (status, headers, body) = send(
        &app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        register_body(),
    )
    .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        body,
        json!({
            "error": "temporarily_unavailable",
            "error_description":
                "The authorization server is temporarily unavailable. Please try again later."
        })
    );
    assert!(headers.get(header::RETRY_AFTER).is_none());

    // Everything else is let through: a cache blip must not sign connected clients out.
    let (status, _, body) = send(
        &app,
        Method::POST,
        "/mcp/oauth/token",
        &form_headers(&[]),
        form(&[("grant_type", "client_credentials")]),
    )
    .await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("unsupported_grant_type"))
    );
    Ok(())
}

// Tests below use the limiter's own API, which the checks above do not need.

#[tokio::test]
async fn only_registration_fails_closed() -> TestResult {
    for reads in [false, true] {
        let limiter = McpRateLimiter::new(Arc::new(BrokenCache { reads }));
        assert_eq!(
            limiter
                .check(McpRateLimitBucket::Register, "198.51.100.1", None)
                .await,
            Err(RateLimitRefusal::Unavailable)
        );
        for open in [
            McpRateLimitBucket::Authorize,
            McpRateLimitBucket::Token,
            McpRateLimitBucket::Revoke,
            McpRateLimitBucket::Consent,
            McpRateLimitBucket::McpRequest,
        ] {
            assert_eq!(
                limiter.check(open, "198.51.100.1", Some("key")).await,
                Ok(())
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn retry_after_is_the_rest_of_the_window_rounded_up() -> TestResult {
    let clock = Arc::new(ManualClock::new(0));
    let limiter = McpRateLimiter::with_store(
        Arc::new(InMemoryRateLimitStore::with_clock(clock.clone())),
        McpOAuthRateLimitConfig::default(),
    );
    limiter.set_limit_override(McpRateLimitBucket::Token, 0);
    // 1_700_000_100_000 ms is the start of a 15-minute window.
    for (offset_ms, expected) in [(0, 900), (100_500, 800), (899_999, 1)] {
        clock.set_ms(1_700_000_100_000 + offset_ms);
        assert_eq!(
            limiter
                .check(McpRateLimitBucket::Token, "198.51.100.1", None)
                .await,
            Err(RateLimitRefusal::TooManyRequests {
                retry_after_secs: expected
            }),
            "{offset_ms}"
        );
    }
    Ok(())
}

fn tools_call(name: &str) -> Option<String> {
    Some(
        json!({"jsonrpc": "2.0", "id": 7, "method": "tools/call", "params": {"name": name, "arguments": {}}})
            .to_string(),
    )
}

fn mcp_headers(credential: Option<(&'static str, String)>) -> Vec<(&'static str, String)> {
    let mut headers = vec![
        ("content-type", "application/json".to_string()),
        ("accept", "application/json, text/event-stream".to_string()),
    ];
    headers.extend(credential);
    headers
}

/// `RequestGate.INVALID_TOKEN_DESCRIPTION`.
const INVALID_TOKEN: &str = "The access token is invalid, expired or has been revoked.";

#[tokio::test]
async fn the_bearer_scheme_is_read_in_any_letter_case() -> TestResult {
    let h = harness();
    let client = register_public(&h.app).await?;
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    let (_, tokens) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
        ],
    )
    .await?;
    let access = tokens["access_token"].as_str().ok_or("access_token")?;
    let refresh = tokens["refresh_token"].as_str().ok_or("refresh_token")?;
    let call = |authorization: String| {
        let app = h.app.clone();
        async move {
            send(
                &app,
                Method::POST,
                "/mcp",
                &mcp_headers(Some(("authorization", authorization))),
                tools_call("list_incidents"),
            )
            .await
        }
    };

    // /^Bearer\s+(.+)$/i: any letter case, any run of whitespace after the scheme.
    let (status, _, body) = call(format!("bEaReR \t {refresh}")).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        body["error_description"],
        "Only an access token can be used here. Refresh tokens, authorization codes and client secrets are for the token endpoint."
    );
    let (status, _, body) = call(format!("BEARER {access}")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn a_refused_access_token_is_told_only_that_it_is_refused() -> TestResult {
    let h = harness();
    let client = register_public(&h.app).await?;
    let (code, verifier) = issue_code(&h, &client, "mcp:read").await?;
    let (_, tokens) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
        ],
    )
    .await?;
    let access = tokens["access_token"]
        .as_str()
        .ok_or("access_token")?
        .to_string();

    // A member who lost access is refused in the same words as a token nobody issued: why is
    // for the logs (AccessTokenAuthenticator).
    let mut lapsed = member("user-1");
    lapsed.has_authorize_mcp_permission = false;
    h.live.upsert("proj-1", lapsed);
    for bearer in [access.clone(), format!("oumcp_at_{}", "A".repeat(43))] {
        let (status, _, body) = send(
            &h.app,
            Method::POST,
            "/mcp",
            &mcp_headers(Some(("authorization", format!("Bearer {bearer}")))),
            tools_call("list_incidents"),
        )
        .await?;
        assert_eq!(
            (status, body["error_description"].as_str()),
            (StatusCode::UNAUTHORIZED, Some(INVALID_TOKEN))
        );
    }
    Ok(())
}

/// An access token, as `Bearer <token>`, issued through the scripted harness.
async fn scripted_bearer(h: &Harness) -> Result<String, Box<dyn std::error::Error>> {
    let client = register_public(&h.app).await?;
    let (code, verifier) = issue_code(h, &client, "mcp:read").await?;
    let (_, tokens) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
        ],
    )
    .await?;
    Ok(format!(
        "Bearer {}",
        tokens["access_token"].as_str().ok_or("access_token")?
    ))
}

#[tokio::test]
async fn a_member_gone_from_the_project_is_refused_like_any_bad_token() -> TestResult {
    let (h, scripted) = scripted_harness();
    let bearer = scripted_bearer(&h).await?;
    scripted
        .gone
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, _, body) = send(
        &h.app,
        Method::POST,
        "/mcp",
        &mcp_headers(Some(("authorization", bearer))),
        tools_call("list_incidents"),
    )
    .await?;
    assert_eq!(
        (status, body["error_description"].as_str()),
        (StatusCode::UNAUTHORIZED, Some(INVALID_TOKEN))
    );
    Ok(())
}

#[tokio::test]
async fn a_standing_that_cannot_be_looked_up_fails_the_request_as_node_fails_it() -> TestResult {
    let (h, scripted) = scripted_harness();
    let bearer = scripted_bearer(&h).await?;
    scripted
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let unexplained = |reference: &str| {
        json!({
            "error": format!("The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {reference}."),
            "reference": reference,
        })
    };

    // The App's answer to an exception it cannot explain (expressErrorHandler), not a challenge:
    // the client keeps its token. Its reference is the request id's (RequestId).
    let mut headers = mcp_headers(Some(("authorization", bearer.clone())));
    headers.push(("x-request-id", "0123ABCD-replica.7".to_string()));
    let (status, answered, body) = send(
        &h.app,
        Method::POST,
        "/mcp",
        &headers,
        tools_call("list_incidents"),
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::INTERNAL_SERVER_ERROR, unexplained("0123abcd"))
    );
    assert_eq!(
        answered
            .get(header::CONTENT_TYPE)
            .map(axum::http::HeaderValue::to_str)
            .transpose()?,
        Some("application/json; charset=utf-8")
    );
    assert_eq!(
        answered
            .get("x-request-id")
            .map(axum::http::HeaderValue::to_str)
            .transpose()?,
        Some("0123ABCD-replica.7")
    );
    assert!(answered.get(header::WWW_AUTHENTICATE).is_none());

    // With no id, one that is not well-formed, or two (which Node reads as one, joined with
    // ", "), the request is given a fresh id, named in the answer and its reference.
    for sent in [vec![], vec!["not-an-id"], vec!["0123abcd", "4567cdef"]] {
        let mut headers = mcp_headers(Some(("authorization", bearer.clone())));
        headers.extend(sent.iter().map(|id| ("x-request-id", id.to_string())));
        let (status, answered, body) = send(
            &h.app,
            Method::POST,
            "/mcp",
            &headers,
            tools_call("list_incidents"),
        )
        .await?;
        let id = answered
            .get("x-request-id")
            .ok_or("x-request-id")?
            .to_str()?;
        assert!(uuid::Uuid::parse_str(id).is_ok(), "{sent:?}: {id}");
        assert_eq!(
            (status, body),
            (StatusCode::INTERNAL_SERVER_ERROR, unexplained(&id[..8])),
            "{sent:?}"
        );
    }

    // The event stream resolves its credential the same way (RequestGate.resolveCredential).
    let (status, _, body) = send(
        &h.app,
        Method::GET,
        "/mcp/events",
        &[
            ("authorization", bearer),
            ("x-request-id", "89abcdef".to_string()),
        ],
        None,
    )
    .await?;
    assert_eq!(
        (status, body),
        (StatusCode::INTERNAL_SERVER_ERROR, unexplained("89abcdef"))
    );
    Ok(())
}

#[tokio::test]
async fn with_oauth_off_an_oumcp_value_is_just_a_key_and_nobody_is_sent_to_sign_in() -> TestResult {
    let mut cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
    cfg.disabled = true;
    let state = Arc::new(McpState::new(cfg, WritePolicy::default()));
    let app = build_router(state);
    for credential in [
        None,
        Some(("x-api-key", format!("oumcp_at_{}", "A".repeat(43)))),
        Some((
            "authorization",
            format!("Bearer oumcp_rt_{}", "A".repeat(43)),
        )),
    ] {
        let (status, headers, body) = send(
            &app,
            Method::POST,
            "/mcp",
            &mcp_headers(credential.clone()),
            tools_call("list_incidents"),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{credential:?}: {body}");
        assert!(headers.get(header::WWW_AUTHENTICATE).is_none());
    }
    Ok(())
}

#[tokio::test]
async fn nothing_the_authorization_server_says_is_stored() -> TestResult {
    let h = harness();
    let (status, headers, _) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        register_body(),
    )
    .await?;
    assert_eq!(status, StatusCode::CREATED);
    let no_store = |headers: &HeaderMap| {
        headers
            .get(header::CACHE_CONTROL)
            .is_some_and(|v| v == "no-store")
            && headers.get(header::PRAGMA).is_some_and(|v| v == "no-cache")
    };
    assert!(no_store(&headers));
    let (status, headers, _) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/token",
        &form_headers(&[]),
        form(&[]),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(no_store(&headers));

    // Nor is a Bearer challenge (sendChallenge sets Cache-Control only).
    let (status, headers, _) = send(
        &h.app,
        Method::POST,
        "/mcp",
        &mcp_headers(None),
        tools_call("list_incidents"),
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        headers.get(header::CACHE_CONTROL).ok_or("cache-control")?,
        "no-store"
    );
    Ok(())
}

#[test]
fn a_challenge_description_is_quoted_as_node_quotes_it() {
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
    let challenge = BearerChallenge::unauthorized(&cfg, "say \"hi\" \\ caf\u{e9} \u{1F600}!");
    // One ' per UTF-16 unit outside printable ASCII, and for " and \ (BearerChallengeBuilder.quote).
    assert!(challenge
        .header_value
        .ends_with("error_description=\"say 'hi' ' caf' ''!\""));
    assert_eq!(
        challenge.error_description,
        "say \"hi\" \\ caf\u{e9} \u{1F600}!"
    );
}

#[tokio::test]
async fn the_discovery_documents_are_nodes() -> TestResult {
    let h = harness();
    let docs = "https://mcp.oneuptime.test/docs/ai/mcp-server";
    for path in [
        "/mcp/.well-known/oauth-protected-resource",
        "/.well-known/oauth-protected-resource/mcp",
        "/.well-known/oauth-protected-resource",
    ] {
        let (status, headers, body) = send(&h.app, Method::GET, path, &[], None).await?;
        assert_eq!(status, StatusCode::OK);
        // Metadata.getProtectedResourceMetadata, field for field.
        assert_eq!(
            body,
            json!({
                "resource": "https://mcp.oneuptime.test/mcp",
                "authorization_servers": ["https://mcp.oneuptime.test/mcp"],
                "scopes_supported": ["mcp:read", "mcp:write"],
                "bearer_methods_supported": ["header"],
                "resource_name": "OneUptime MCP Server",
                "resource_documentation": docs,
            })
        );
        assert_eq!(
            headers.get(header::CACHE_CONTROL).ok_or(path)?,
            "public, max-age=300"
        );
    }
    let expected_server = |cimd: bool| {
        let mut doc = json!({
            "issuer": "https://mcp.oneuptime.test/mcp",
            "authorization_endpoint": "https://mcp.oneuptime.test/mcp/oauth/authorize",
            "token_endpoint": "https://mcp.oneuptime.test/mcp/oauth/token",
            "registration_endpoint": "https://mcp.oneuptime.test/mcp/oauth/register",
            "revocation_endpoint": "https://mcp.oneuptime.test/mcp/oauth/revoke",
            "scopes_supported": ["mcp:read", "mcp:write", "offline_access"],
            "response_types_supported": ["code"],
            "response_modes_supported": ["query"],
            "grant_types_supported": ["authorization_code", "refresh_token"],
            "token_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
            "revocation_endpoint_auth_methods_supported": ["none", "client_secret_post", "client_secret_basic"],
            "code_challenge_methods_supported": ["S256"],
            "authorization_response_iss_parameter_supported": true,
            "service_documentation": docs,
        });
        if cimd {
            doc["client_id_metadata_document_supported"] = json!(true);
        }
        doc
    };
    for path in [
        "/.well-known/oauth-authorization-server/mcp",
        "/mcp/.well-known/oauth-authorization-server",
        "/.well-known/oauth-authorization-server",
    ] {
        let (status, headers, body) = send(&h.app, Method::GET, path, &[], None).await?;
        assert_eq!((status, body), (StatusCode::OK, expected_server(true)));
        assert_eq!(
            headers.get(header::CACHE_CONTROL).ok_or(path)?,
            "public, max-age=300"
        );
    }
    // Advertised only when this instance can fetch such documents.
    let mut cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
    cfg.cimd_enabled = false;
    assert_eq!(cfg.authorization_server_metadata(), expected_server(false));
    Ok(())
}

/// The App's `CORS_EXPOSED_HEADERS`, as the `cors` package joins them.
const APP_EXPOSED_HEADERS: &str = "x-oneuptime-replay-directive,x-oneuptime-replay-config-epoch,x-oneuptime-replay-reason,Retry-After,x-oneuptime-fields-left-out,x-oneuptime-write-warning,x-request-id";

/// The same, as `setDefaultHeaders` joins them when it answers in `cors`'s place.
const APP_EXPOSED_HEADERS_SPACED: &str = "x-oneuptime-replay-directive, x-oneuptime-replay-config-epoch, x-oneuptime-replay-reason, Retry-After, x-oneuptime-fields-left-out, x-oneuptime-write-warning, x-request-id";

const MCP_ALLOWED: &str = "Content-Type, Accept, Authorization, mcp-protocol-version, x-api-key";
const EVENTS_ALLOWED: &str =
    "Content-Type, Accept, Authorization, mcp-protocol-version, x-api-key, Last-Event-ID";
const OAUTH_ALLOWED: &str = "Content-Type, Accept, Authorization, mcp-protocol-version";
const APP_ALLOWED: &str = "X-Requested-With, X-HTTP-Method-Override, Content-Type, Accept, Authorization, DNT, X-CustomHeader, Keep-Alive, User-Agent, If-Modified-Since, Cache-Control, x-oneuptime-token, x-oneuptime-app-identifier";

/// An answer's CORS headers (and `Vary` and `Content-Length`, which a preflight sets), sorted.
fn cors_headers_of(headers: &HeaderMap) -> Vec<(String, String)> {
    let mut named: Vec<(String, String)> = headers
        .iter()
        .filter(|(name, _)| {
            name.as_str().starts_with("access-control-")
                || *name == header::VARY
                || *name == header::CONTENT_LENGTH
        })
        .map(|(name, value)| {
            (
                name.to_string(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    named.sort();
    named
}

fn sorted_pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = expected
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect();
    pairs.sort();
    pairs
}

/// An answer's CORS headers, leaving out its `Content-Length`, which only a preflight's is
/// about CORS.
fn cors_headers_of_answer(headers: &HeaderMap) -> Vec<(String, String)> {
    cors_headers_of(headers)
        .into_iter()
        .filter(|(name, _)| name != "content-length")
        .collect()
}

/// A browser's preflight: from another origin, naming the method and the headers it will send.
async fn preflight(
    app: &Router,
    path: &str,
    requested: &[&str],
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut headers = vec![
        ("origin", "https://client.example".to_string()),
        ("access-control-request-method", "POST".to_string()),
    ];
    headers.extend(
        requested
            .iter()
            .map(|value| ("access-control-request-headers", value.to_string())),
    );
    send(app, Method::OPTIONS, path, &headers, None).await
}

/// The `cors` package's answer to a preflight, with the App's `CorsOptions`.
fn app_preflight_answer(allowed: Option<&str>) -> Vec<(String, String)> {
    let mut expected = vec![
        ("access-control-allow-origin", "*"),
        (
            "access-control-allow-methods",
            "GET,HEAD,PUT,PATCH,POST,DELETE",
        ),
        ("vary", "Access-Control-Request-Headers"),
        ("access-control-max-age", "86400"),
        ("access-control-expose-headers", APP_EXPOSED_HEADERS),
        ("content-length", "0"),
    ];
    expected.extend(allowed.map(|allowed| ("access-control-allow-headers", allowed)));
    sorted_pairs(&expected)
}

/// A CloudEvents validation request: an `OPTIONS` naming its sender, which no preflight is.
fn cloud_events_validation() -> Vec<(&'static str, String)> {
    vec![("webhook-request-origin", "eventgrid.azure.net".to_string())]
}

#[tokio::test]
async fn every_route_answers_a_preflight_as_nodes_app_does() -> TestResult {
    let h = harness();
    // The App's cors answers every preflight itself, before any route sees it - the back
    // channel's and the discovery documents' too - and allows the headers asked for, all of
    // them, or none when none were.
    for path in [
        "/mcp",
        "/mcp/events",
        "/mcp/webhooks",
        "/mcp/webhooks/w-1",
        "/mcp/tools",
        "/mcp/health",
        "/.well-known/oauth-protected-resource",
        "/mcp/.well-known/oauth-authorization-server",
        "/mcp/oauth/token",
        "/mcp/oauth/register",
        "/mcp/oauth/revoke",
        "/mcp/oauth/authorize",
        "/mcp/oauth/consent/approve",
    ] {
        let (status, headers, _) = preflight(&h.app, path, &["content-type,last-event-id"]).await?;
        assert_eq!(status, StatusCode::NO_CONTENT, "{path}");
        assert_eq!(
            cors_headers_of(&headers),
            app_preflight_answer(Some("content-type,last-event-id")),
            "{path}"
        );
    }
    let (_, headers, _) =
        preflight(&h.app, "/mcp", &["authorization", "mcp-protocol-version"]).await?;
    assert_eq!(
        cors_headers_of(&headers),
        app_preflight_answer(Some("authorization, mcp-protocol-version"))
    );
    let (_, headers, _) = preflight(&h.app, "/mcp/oauth/token", &[]).await?;
    assert_eq!(cors_headers_of(&headers), app_preflight_answer(None));
    let (_, headers, _) = send(&h.app, Method::OPTIONS, "/mcp", &[], None).await?;
    assert_eq!(cors_headers_of(&headers), app_preflight_answer(None));
    Ok(())
}

#[tokio::test]
async fn every_answer_is_open_to_any_origin_with_its_routes_own_headers() -> TestResult {
    let h = harness();
    let exposed_with_challenge = format!("{APP_EXPOSED_HEADERS}, WWW-Authenticate");

    // The MCP route (CorsMiddleware, then mcpCorsMiddleware) - a refusal too, whose challenge a
    // browser-based client must read.
    for method in [Method::POST, Method::GET, Method::DELETE] {
        let (_, headers, _) = send(
            &h.app,
            method.clone(),
            "/mcp",
            &json_headers(),
            Some(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_string()),
        )
        .await?;
        assert_eq!(
            cors_headers_of_answer(&headers),
            sorted_pairs(&[
                ("access-control-allow-origin", "*"),
                ("access-control-allow-headers", MCP_ALLOWED),
                ("access-control-expose-headers", &exposed_with_challenge),
            ]),
            "{method}"
        );
    }
    // The events routes (eventsCorsMiddleware): the id of the last event read is allowed too.
    for (method, path) in [
        (Method::GET, "/mcp/events"),
        (Method::GET, "/mcp/webhooks"),
        (Method::POST, "/mcp/webhooks"),
        (Method::DELETE, "/mcp/webhooks/w-1"),
    ] {
        let (_, headers, _) = send(&h.app, method, path, &json_headers(), None).await?;
        assert_eq!(
            cors_headers_of_answer(&headers),
            sorted_pairs(&[
                ("access-control-allow-origin", "*"),
                ("access-control-allow-headers", EVENTS_ALLOWED),
                ("access-control-expose-headers", &exposed_with_challenge),
            ]),
            "{path}"
        );
    }
    // The discovery documents and the back channel (OAuthHttp.setCorsHeaders).
    for (method, path) in [
        (Method::GET, "/.well-known/oauth-protected-resource"),
        (Method::GET, "/.well-known/oauth-authorization-server/mcp"),
        (Method::POST, "/mcp/oauth/token"),
        (Method::POST, "/mcp/oauth/register"),
        (Method::POST, "/mcp/oauth/revoke"),
    ] {
        let (_, headers, _) = send(&h.app, method, path, &form_headers(&[]), form(&[])).await?;
        assert_eq!(
            cors_headers_of_answer(&headers),
            sorted_pairs(&[
                ("access-control-allow-origin", "*"),
                ("access-control-allow-methods", "GET, POST, OPTIONS"),
                ("access-control-allow-headers", OAUTH_ALLOWED),
                ("access-control-expose-headers", APP_EXPOSED_HEADERS),
            ]),
            "{path}"
        );
    }
    // The routes with nothing of their own: the App's alone. The consent calls ride on the
    // member's session, which no browser sends to another origin under `*`.
    for (method, path) in [
        (Method::GET, "/mcp/tools"),
        (Method::GET, "/mcp/health"),
        (Method::GET, "/mcp/oauth/authorize"),
        (Method::POST, "/mcp/oauth/consent/deny"),
    ] {
        let (_, headers, _) = send(
            &h.app,
            method,
            path,
            &json_headers(),
            Some("{}".to_string()),
        )
        .await?;
        assert_eq!(
            cors_headers_of_answer(&headers),
            sorted_pairs(&[
                ("access-control-allow-origin", "*"),
                ("access-control-expose-headers", APP_EXPOSED_HEADERS),
            ]),
            "{path}"
        );
    }

    // With OAuth off there is no challenge to read, and it is not exposed; the authorization
    // server's routes are not this router's, and the host answers them.
    let mut cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
    cfg.disabled = true;
    let off = build_router(Arc::new(McpState::new(cfg, WritePolicy::default())));
    for path in ["/mcp", "/mcp/events"] {
        let (_, headers, _) = send(&off, Method::GET, path, &[], None).await?;
        assert_eq!(
            headers
                .get(header::ACCESS_CONTROL_EXPOSE_HEADERS)
                .map(|v| v.as_bytes()),
            Some(APP_EXPOSED_HEADERS.as_bytes()),
            "{path}"
        );
    }
    let (status, headers, _) = preflight(&off, "/mcp/oauth/token", &[]).await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    Ok(())
}

#[tokio::test]
async fn a_cloud_events_validation_reaches_the_routes_own_answer() -> TestResult {
    let h = harness();
    // Not a preflight: the App lets it through to the route's own answer, with the CORS
    // headers setDefaultHeaders sends in cors's place, and the route's own over them.
    let validation = cloud_events_validation();
    let app_fallback = |allowed: &'static str, methods: &'static str| {
        vec![
            ("access-control-allow-origin", "*"),
            ("access-control-allow-methods", methods),
            ("access-control-max-age", "86400"),
            ("access-control-allow-headers", allowed),
        ]
    };
    let spaced_with_challenge = format!("{APP_EXPOSED_HEADERS_SPACED}, WWW-Authenticate");
    for (path, allowed) in [("/mcp", MCP_ALLOWED), ("/mcp/events", EVENTS_ALLOWED)] {
        let (status, headers, _) = send(&h.app, Method::OPTIONS, path, &validation, None).await?;
        assert_eq!(status, StatusCode::OK, "{path}");
        let mut expected = app_fallback(allowed, "GET,PUT,POST,DELETE,OPTIONS");
        expected.push(("access-control-expose-headers", &spaced_with_challenge));
        assert_eq!(
            cors_headers_of_answer(&headers),
            sorted_pairs(&expected),
            "{path}"
        );
    }
    let (status, headers, _) = send(
        &h.app,
        Method::OPTIONS,
        "/mcp/oauth/token",
        &validation,
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let mut expected = app_fallback(OAUTH_ALLOWED, "GET, POST, OPTIONS");
    expected.push(("access-control-expose-headers", APP_EXPOSED_HEADERS_SPACED));
    assert_eq!(cors_headers_of_answer(&headers), sorted_pairs(&expected));
    // A route with no answer of its own to one keeps setDefaultHeaders' (Node's App then
    // answers its 404, this router its 405).
    let (_, headers, _) = send(&h.app, Method::OPTIONS, "/mcp/tools", &validation, None).await?;
    let mut expected = app_fallback(APP_ALLOWED, "GET,PUT,POST,DELETE,OPTIONS");
    expected.push(("access-control-expose-headers", APP_EXPOSED_HEADERS_SPACED));
    assert_eq!(cors_headers_of_answer(&headers), sorted_pairs(&expected));
    // A preflight naming the same sender is still a preflight.
    let mut both = cloud_events_validation();
    both.push(("access-control-request-method", "POST".to_string()));
    let (status, headers, _) = send(&h.app, Method::OPTIONS, "/mcp", &both, None).await?;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert_eq!(cors_headers_of(&headers), app_preflight_answer(None));
    Ok(())
}

#[tokio::test]
async fn an_authorization_request_is_read_in_nodes_order_and_words() -> TestResult {
    let h = harness();
    let client = register_public(&h.app).await?;
    let start = |edit: &dyn Fn(&mut AuthorizeParams)| {
        let mut params = authorize_params(&client, REDIRECT_URI, None);
        edit(&mut params);
        let oauth = Arc::clone(&h.state.oauth);
        async move { oauth.start_authorization(params, Utc::now()).await }
    };
    let refusal = |result: Result<PendingAuthRequest, OAuthError>| {
        result
            .err()
            .map(|e| (e.code.to_string(), e.description))
            .unwrap_or_default()
    };
    let says = |code: &str, description: &str| (code.to_string(), description.to_string());

    // Who the client is and where its answer goes come first (resolveClientAndRedirectUri):
    // a request wrong in every way is refused for its client.
    assert_eq!(
        refusal(start(&|p| p.client_id = String::new()).await),
        says("invalid_request", "client_id is required.")
    );
    assert_eq!(
        refusal(
            start(&|p| {
                p.client_id = "no-such-client".to_string();
                p.response_type = "token".to_string();
            })
            .await
        )
        .0,
        "invalid_client"
    );
    assert_eq!(
        refusal(start(&|p| p.redirect_uri = String::new()).await),
        says("invalid_request", "redirect_uri is required.")
    );

    // Then the rest, in AuthorizationRequest.parse's order and words.
    let long_state = "\u{1F600}".repeat(513); // 1026 UTF-16 units
    assert_eq!(
        refusal(
            start(&|p| {
                p.state = ParamValue::Text(long_state.clone());
                p.response_type = String::new();
            })
            .await
        ),
        says(
            "invalid_request",
            "state must be a single value of at most 1024 characters."
        )
    );
    assert!(
        start(&|p| p.state = ParamValue::Text("\u{e9}".repeat(1024)))
            .await
            .is_ok()
    );
    assert_eq!(
        refusal(start(&|p| p.response_type = String::new()).await),
        says("invalid_request", "response_type must be \"code\".")
    );
    assert_eq!(
        refusal(start(&|p| p.response_type = "token".to_string()).await),
        says(
            "unsupported_response_type",
            "response_type must be \"code\"."
        )
    );
    assert_eq!(
        refusal(
            start(&|p| {
                p.code_challenge = String::new();
                p.code_challenge_method = "plain".to_string();
            })
            .await
        ),
        says(
            "invalid_request",
            "code_challenge is required: this server requires PKCE."
        )
    );
    for method in ["", "plain", "s256"] {
        assert_eq!(
            refusal(start(&|p| p.code_challenge_method = method.to_string()).await),
            says("invalid_request", "code_challenge_method must be \"S256\".")
        );
    }
    assert_eq!(
        refusal(start(&|p| p.code_challenge = "short".to_string()).await),
        says(
            "invalid_request",
            "code_challenge is not a valid S256 challenge (43 base64url characters)."
        )
    );

    // Scopes this server does not issue are ignored; read is always granted with write, and
    // given when no access scope is named (readScopes).
    for (asked, granted) in [
        (None, vec![McpOAuthScope::Read]),
        (Some(""), vec![McpOAuthScope::Read]),
        (
            Some("openid mcp:write profile"),
            vec![McpOAuthScope::Read, McpOAuthScope::Write],
        ),
        (
            Some("offline_access"),
            vec![McpOAuthScope::Read, McpOAuthScope::OfflineAccess],
        ),
        (Some("email"), vec![McpOAuthScope::Read]),
    ] {
        let pending = start(&|p| {
            p.scope = asked.map_or(ParamValue::Absent, |a| ParamValue::Text(a.to_string()))
        })
        .await?;
        assert_eq!(pending.scopes, granted, "{asked:?}");
    }
    for malformed in [
        "mcp:read  mcp:write",
        " mcp:read",
        "mcp:read\tmcp:write",
        "caf\u{e9}",
    ] {
        assert_eq!(
            refusal(start(&|p| p.scope = ParamValue::Text(malformed.to_string())).await),
            says(
                "invalid_scope",
                "scope must be a space-delimited list of scope names."
            ),
            "{malformed:?}"
        );
    }

    // Over HTTP, a parameter left out is named rather than failing to deserialize.
    let (status, _, body) = send(
        &h.app,
        Method::GET,
        &format!("/mcp/oauth/authorize?client_id={client}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error_description"], "redirect_uri is required.");
    Ok(())
}

#[tokio::test]
async fn a_consent_that_fails_inside_the_server_says_only_that_it_failed() -> TestResult {
    let (h, scripted) = scripted_harness();
    let (_client, _verifier, request_id) = open_request(&h, "mcp:read").await?;
    scripted
        .fail
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let token = session_token(&h, "user-1")?;
    let (status, headers, body) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/consent/approve",
        &with_session(&token),
        Some(json!({"requestId": request_id, "projectId": "proj-1"}).to_string()),
    )
    .await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    // Not "the database could not be reached": that describes the inside of the server.
    assert_eq!(
        body,
        json!({
            "error": "server_error",
            "error_description": "Something went wrong on our side. Please try again in a few minutes."
        })
    );
    assert_eq!(
        headers.get(header::CACHE_CONTROL).ok_or("cache-control")?,
        "no-store"
    );
    Ok(())
}

#[tokio::test]
async fn a_metadata_document_is_fetched_again_once_its_lifetime_has_passed() -> TestResult {
    let (base, hits) = fake_cimd_server().await?;
    let cimd = test_cimd();
    let client_id = format!("{base}/nameless.json"); // max-age = 600
    let count = || hits.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(cimd.resolve(&client_id).await?.client_name, "MCP Client");
    assert!(cimd.resolve(&client_id).await.is_ok());
    assert_eq!(count(), 1, "served from the cache while fresh");
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(601)).await;
    tokio::time::resume();
    assert!(cimd.resolve(&client_id).await.is_ok());
    assert_eq!(count(), 2, "fetched again once stale");
    Ok(())
}

#[tokio::test]
async fn a_metadata_document_url_is_checked_before_anything_is_fetched() -> TestResult {
    // Unparseable, though it looks the part.
    assert!(!CimdResolver::is_metadata_document_url(
        "https://[::1/client.json"
    ));
    let refusal = test_cimd()
        .resolve("ftp://cimd.test/client.json")
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(refusal.code, "invalid_client_metadata");
    // A production resolver fetches over https only, and only from public addresses: a host
    // resolving to this machine is never asked (ClientIdMetadataDocument's SSRF rules).
    let production = CimdResolver::new().with_test_transport(Arc::new(FakeDns), Vec::new(), false);
    let refusal = production
        .resolve("https://cimd.test/client.json")
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        (refusal.code, refusal.description.as_str()),
        (
            "temporarily_unavailable",
            "The client metadata document could not be retrieved."
        )
    );
    Ok(())
}

#[tokio::test]
async fn the_system_resolver_reads_addresses_and_asks_dns_for_names() -> TestResult {
    let dns = SystemCimdDnsLookup;
    let literal: std::net::IpAddr = "203.0.113.9".parse()?;
    assert_eq!(dns.resolve("203.0.113.9", 443).await?, vec![literal]);
    let local = dns.resolve("localhost", 443).await?;
    assert!(!local.is_empty() && local.iter().all(std::net::IpAddr::is_loopback));
    assert!(dns.resolve("no-such-host.invalid", 443).await.is_err());
    Ok(())
}

#[tokio::test]
async fn an_access_token_and_a_delegation_token_are_checked_before_they_are_trusted() -> TestResult
{
    let h = harness();
    let refusal = h
        .state
        .oauth
        .authenticate_access_token("oumcp_at_short", Utc::now())
        .await
        .err()
        .ok_or("refused")?;
    assert!(matches!(
        refusal,
        AccessTokenRefusal::Challenged(challenge) if challenge.error_description == INVALID_TOKEN
    ));
    let refusal = h
        .state
        .oauth
        .verify_delegation_token("not.a.jwt", Utc::now())
        .err()
        .ok_or("refused")?;
    assert_eq!(refusal.code, "invalid_token");
    assert_eq!(
        RateLimitRefusal::Unavailable.status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
    Ok(())
}

#[tokio::test]
async fn with_oauth_off_the_authorization_server_is_not_there() -> TestResult {
    let mut cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
    cfg.disabled = true;
    let state = Arc::new(McpState::new(cfg, WritePolicy::default()));
    let app = build_router(Arc::clone(&state));
    for path in [
        "/.well-known/oauth-protected-resource",
        "/.well-known/oauth-authorization-server",
    ] {
        let (status, _, _) = send(&app, Method::GET, path, &[], None).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    let metadata = ClientMetadata::parse_registration_request(&json!({
        "redirect_uris": [REDIRECT_URI],
        "token_endpoint_auth_method": "none"
    }))?;
    let refusal = state
        .oauth
        .register_client(metadata, Utc::now())
        .err()
        .ok_or("refused")?;
    assert_eq!(refusal.status, StatusCode::NOT_FOUND);
    Ok(())
}

#[tokio::test]
async fn with_oauth_off_the_host_answers_for_the_authorization_servers_routes() -> TestResult {
    let mut cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "k");
    cfg.disabled = true;
    let mcp = build_router(Arc::new(McpState::new(cfg, WritePolicy::default())));
    // The host's not-found answer: Node's App sends this one (StartServer's addDefaultRoutes).
    let app = Router::new()
        .merge(mcp)
        .fallback(|uri: axum::http::Uri| async move {
            (
                StatusCode::NOT_FOUND,
                axum::Json(json!({"message": format!("Page not found - {uri}")})),
            )
        });
    for (method, path) in [
        (Method::GET, "/mcp/.well-known/oauth-protected-resource"),
        (Method::GET, "/.well-known/oauth-protected-resource/mcp"),
        (Method::GET, "/.well-known/oauth-protected-resource"),
        (Method::GET, "/.well-known/oauth-authorization-server/mcp"),
        (Method::GET, "/mcp/.well-known/oauth-authorization-server"),
        (Method::GET, "/.well-known/oauth-authorization-server"),
        (Method::GET, "/mcp/oauth/authorize?client_id=c"),
        (Method::POST, "/mcp/oauth/authorize"),
        (Method::POST, "/mcp/oauth/token"),
        (Method::POST, "/mcp/oauth/register"),
        (Method::POST, "/mcp/oauth/revoke"),
        (Method::POST, "/mcp/oauth/consent/details"),
        (Method::POST, "/mcp/oauth/consent/approve"),
        (Method::POST, "/mcp/oauth/consent/deny"),
    ] {
        let (status, headers, body) =
            send(&app, method, path, &json_headers(), Some("{}".to_string())).await?;
        assert_eq!(
            (status, body),
            (
                StatusCode::NOT_FOUND,
                json!({"message": format!("Page not found - {path}")})
            ),
            "{path}"
        );
        assert!(headers.get(header::ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }
    Ok(())
}

#[tokio::test]
async fn an_oversized_or_unreadable_body_is_refused_before_it_is_used() -> TestResult {
    let h = harness();
    // Refused as Node's StartServer refuses a body on any route, before the endpoint runs.
    let too_large = "What was sent is larger than the 64\u{a0}KB OneUptime takes in one request to this address, so this did not finish. Try again with less at once.";
    let paths = [
        "/mcp/oauth/register",
        "/mcp/oauth/authorize",
        "/mcp/oauth/token",
        "/mcp/oauth/revoke",
    ];
    for path in paths {
        // However large it is: axum's own limit, 2 MiB, used to answer it in its own words.
        for big in ["x".repeat(OAUTH_MAX_BODY_BYTES + 1), "x".repeat(3 << 20)] {
            let (status, _, body) =
                send(&h.app, Method::POST, path, &json_headers(), Some(big)).await?;
            assert_eq!(
                (status, body["error"].clone()),
                (StatusCode::PAYLOAD_TOO_LARGE, json!(too_large)),
                "{path}"
            );
        }
        for not_json in ["{not json", "\"a string\"", "1"] {
            let (status, _, body) = send(
                &h.app,
                Method::POST,
                path,
                &json_headers(),
                Some(not_json.to_string()),
            )
            .await?;
            assert_eq!(
                (status, body["error"].clone()),
                (
                    StatusCode::BAD_REQUEST,
                    json!(BodyRefusal::InvalidJson.message())
                ),
                "{path} {not_json}"
            );
        }
    }
    // A value that is no string is not sent (`OAuthHttp.getString`), and refused as Node refuses
    // a parameter that is missing.
    let client = register_public(&h.app).await?;
    for (path, body, description) in [
        (
            "/mcp/oauth/authorize",
            json!({"client_id": 5}),
            "client_id is required.",
        ),
        (
            "/mcp/oauth/token",
            json!({"grant_type": 5}),
            "grant_type is required.",
        ),
        (
            "/mcp/oauth/revoke",
            json!({"token": ["a", "b"], "client_id": client}),
            "token is required.",
        ),
    ] {
        let (status, _, reply) = send(
            &h.app,
            Method::POST,
            path,
            &json_headers(),
            Some(body.to_string()),
        )
        .await?;
        assert_eq!(
            (status, reply),
            (
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid_request", "error_description": description})
            ),
            "{path}"
        );
    }
    // An empty body is no parameters at all, as body-parser reads it.
    let (status, _, body) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/token",
        &json_headers(),
        Some(String::new()),
    )
    .await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::BAD_REQUEST, json!("invalid_request"))
    );
    // An authorization request may be POSTed as a form (RFC 6749 section 3.1), and is counted.
    let challenge = Pkce::compute_challenge(&"v".repeat(50));
    let body = form(&[
        ("response_type", "code"),
        ("client_id", &client),
        ("redirect_uri", REDIRECT_URI),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
    ]);
    let (status, _, reply) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/authorize",
        &form_headers(&[]),
        body.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    h.state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Authorize, 0);
    let (status, _, _) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/authorize",
        &form_headers(&[]),
        body,
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn a_consent_request_is_settled_once_by_a_member_allowed_to_settle_it() -> TestResult {
    let (h, scripted) = scripted_harness();
    let session = session_token(&h, "user-1")?;
    let consent = |path: &'static str, body: Value| {
        let app = h.app.clone();
        let headers = with_session(&session);
        async move { send(&app, Method::POST, path, &headers, Some(body.to_string())).await }
    };

    // Requests nobody opened.
    for path in [
        "/mcp/oauth/consent/details",
        "/mcp/oauth/consent/approve",
        "/mcp/oauth/consent/deny",
    ] {
        let (status, _, _) =
            consent(path, json!({"requestId": "nope", "projectId": "proj-1"})).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    // A member gone from the project, or without the permission, cannot approve.
    let (client, verifier, request_id) = open_request(&h, "mcp:read mcp:write").await?;
    let approve = json!({"requestId": request_id, "projectId": "proj-1"});
    scripted
        .gone
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (status, _, body) = consent("/mcp/oauth/consent/approve", approve.clone()).await?;
    assert_eq!(
        (status, body["error"].clone()),
        (StatusCode::FORBIDDEN, json!("access_denied"))
    );
    scripted
        .gone
        .store(false, std::sync::atomic::Ordering::SeqCst);
    let mut lapsed = member("user-1");
    lapsed.sso_fresh = false;
    h.live.upsert("proj-1", lapsed);
    let (status, _, _) = consent("/mcp/oauth/consent/approve", approve.clone()).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    h.live.upsert("proj-1", member("user-1"));

    // The member may grant less than was asked - read only - but never more.
    let narrowed = json!({"requestId": request_id, "projectId": "proj-1", "scopes": ["mcp:read"]});
    let (status, _, body) = consent("/mcp/oauth/consent/approve", narrowed).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let code = body["code"].as_str().ok_or("code")?.to_string();
    let (status, tokens) = token(
        &h.app,
        &[
            ("grant_type", "authorization_code"),
            ("code", &code),
            ("code_verifier", &verifier),
            ("client_id", &client),
        ],
    )
    .await?;
    assert_eq!(
        (status, tokens["scope"].clone()),
        (StatusCode::OK, json!("mcp:read"))
    );

    // Once settled, it is settled.
    for path in [
        "/mcp/oauth/consent/details",
        "/mcp/oauth/consent/approve",
        "/mcp/oauth/consent/deny",
    ] {
        let (status, _, _) = consent(path, approve.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}");
    }

    // A refusal goes back to the client as access_denied, with its state.
    let (_, _, request_id) = open_request(&h, "mcp:read").await?;
    let (status, _, body) =
        consent("/mcp/oauth/consent/deny", json!({"requestId": request_id})).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(body["redirectUri"]
        .as_str()
        .is_some_and(|u| u.contains("error=access_denied")));

    // Counted like every consent call.
    h.state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Consent, 0);
    for path in ["/mcp/oauth/consent/approve", "/mcp/oauth/consent/deny"] {
        let (status, _, _) = consent(path, approve.clone()).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{path}");
    }
    Ok(())
}

fn gzip(bytes: &[u8]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(bytes)?;
    Ok(encoder.finish()?)
}

async fn send_bytes(
    app: &Router,
    path: &str,
    headers: &[(&str, String)],
    body: Vec<u8>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder().method(Method::POST).uri(path);
    for (name, value) in headers {
        request = request.header(*name, value.as_str());
    }
    let response = app.clone().oneshot(request.body(Body::from(body))?).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        headers,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// The parameters each endpoint reads are those Node's endpoints find in `req.body` and
/// `req.query` (`OAuthHttp.getParameters`, `getString`, `AuthorizationRequest`), as Node's App
/// parsed them: a form as qs reads one, JSON only when it is labelled JSON, and nothing from a
/// body the App hands on as bytes.
#[tokio::test]
async fn parameters_are_read_as_nodes_endpoints_read_them() -> TestResult {
    let h = harness();
    let token_refusal = |reply: (StatusCode, HeaderMap, Value)| (reply.0, reply.2);
    let grant_type_missing = (
        StatusCode::BAD_REQUEST,
        json!({"error": "invalid_request", "error_description": "grant_type is required."}),
    );

    // A form parameter sent twice, or with brackets, is an array or an object: not sent.
    for body in [
        "grant_type=refresh_token&grant_type=refresh_token",
        "grant_type[]=refresh_token",
        "grant_type[x]=refresh_token",
        "grant_type=&grant_type=refresh_token",
    ] {
        let reply = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/token",
            &form_headers(&[]),
            Some(body.to_string()),
        )
        .await?;
        assert_eq!(token_refusal(reply), grant_type_missing, "{body}");
    }
    // ...and one qs reads as a single string is read, however it was spelled: the request goes
    // on to who is asking.
    for body in [
        "[grant_type]=refresh_token",
        "grant_type=refresh_token&[grant_type]=",
    ] {
        let (_, _, reply) = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/token",
            &form_headers(&[]),
            Some(body.to_string()),
        )
        .await?;
        assert_eq!(
            reply["error_description"],
            json!("client_id is required."),
            "{body}"
        );
    }

    // A body no parser reads is `{}`, unread: JSON labelled as text is not JSON, and a text
    // body larger than the limit is not refused for it.
    for body in [
        json!({"grant_type": "refresh_token"}).to_string(),
        "x".repeat(3 << 20),
    ] {
        let reply = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/token",
            &[("content-type", "text/plain".to_string())],
            Some(body),
        )
        .await?;
        assert_eq!(token_refusal(reply), grant_type_missing);
    }
    // A JSON array is a body, but no parameters.
    let reply = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/token",
        &json_headers(),
        Some("[1]".to_string()),
    )
    .await?;
    assert_eq!(token_refusal(reply), grant_type_missing);

    // A body gzipped as the App reads gzip reaches the endpoint as its bytes, which hold no
    // parameters: the request reads as an empty one, in Node as here. Spelled otherwise, the
    // encoding is body-parser's, which inflates and parses it.
    let registration =
        json!({"redirect_uris": [REDIRECT_URI], "token_endpoint_auth_method": "none"});
    for (encoding, status) in [
        ("gzip", StatusCode::BAD_REQUEST),
        ("x-gzip", StatusCode::BAD_REQUEST),
        ("GZIP", StatusCode::CREATED),
    ] {
        let mut gzipped = json_headers();
        gzipped.push(("content-encoding", encoding.to_string()));
        let (got, _, body) = send_bytes(
            &h.app,
            "/mcp/oauth/register",
            &gzipped,
            gzip(registration.to_string().as_bytes())?,
        )
        .await?;
        assert_eq!(got, status, "{encoding}: {body}");
    }
    let mut gzipped = json_headers();
    gzipped.push(("content-encoding", "gzip".to_string()));
    let reply = send_bytes(
        &h.app,
        "/mcp/oauth/token",
        &gzipped,
        gzip(
            json!({"grant_type": "refresh_token"})
                .to_string()
                .as_bytes(),
        )?,
    )
    .await?;
    assert_eq!(token_refusal(reply), grant_type_missing);

    // A registration is its body, whatever it is: a form's arrays are arrays, and anything but
    // an object is no metadata.
    let (status, _, body) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/register",
        &form_headers(&[]),
        Some(format!(
            "redirect_uris[]={}&token_endpoint_auth_method=none&client_name=Form",
            urlencoding(REDIRECT_URI)
        )),
    )
    .await?;
    assert_eq!(
        (status, body["client_name"].clone()),
        (StatusCode::CREATED, json!("Form"))
    );
    let (status, _, body) = send(
        &h.app,
        Method::POST,
        "/mcp/oauth/register",
        &json_headers(),
        Some("[]".to_string()),
    )
    .await?;
    assert_eq!(
        (status, body),
        (
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid_client_metadata", "error_description": "Client metadata must be a JSON object."})
        )
    );

    // Bodies body-parser refuses, in the App's words.
    let refused = |reply: (StatusCode, HeaderMap, Value)| (reply.0, reply.2["error"].clone());
    for (content_type, body, refusal) in [
        (
            "application/x-www-form-urlencoded",
            vec!["a=1"; 1001].join("&"),
            BodyRefusal::TooManyFields,
        ),
        (
            "application/x-www-form-urlencoded",
            format!("a{}=1", "[b]".repeat(33)),
            BodyRefusal::TooDeep,
        ),
        (
            "application/x-www-form-urlencoded; charset=utf8",
            "a=1".to_string(),
            BodyRefusal::CharsetUnsupported,
        ),
        (
            "application/json; charset=latin1",
            "{}".to_string(),
            BodyRefusal::CharsetUnsupported,
        ),
        (
            "application/json; charset=utf-16",
            "{}".to_string(),
            BodyRefusal::CharsetUnsupported,
        ),
    ] {
        let reply = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/token",
            &[("content-type", content_type.to_string())],
            Some(body),
        )
        .await?;
        assert_eq!(
            refused(reply),
            (refusal.status(), json!(refusal.message())),
            "{content_type}"
        );
    }
    // UTF-8, however it is written, is read, and the request goes on to who is asking.
    for content_type in [
        "application/json; charset=\"UTF-8\"",
        "application/x-www-form-urlencoded; Charset=utf-8",
    ] {
        let body = if content_type.contains("json") {
            json!({"grant_type": "refresh_token"}).to_string()
        } else {
            "grant_type=refresh_token".to_string()
        };
        let (_, _, reply) = send(
            &h.app,
            Method::POST,
            "/mcp/oauth/token",
            &[("content-type", content_type.to_string())],
            Some(body),
        )
        .await?;
        assert_eq!(
            reply["error_description"],
            json!("client_id is required."),
            "{content_type}"
        );
    }

    // `state` and `scope` are read as they came: anything but one string is refused, in
    // AuthorizationRequest's order, after who the client is and where its answer goes. An empty
    // state is kept, and an empty resource is not sent.
    let client = register_public(&h.app).await?;
    let challenge = Pkce::compute_challenge(&"v".repeat(50));
    let authorize = |extra: &str| {
        format!(
            "/mcp/oauth/authorize?response_type=code&client_id={}&redirect_uri={}&code_challenge={challenge}&code_challenge_method=S256{extra}",
            urlencoding(&client),
            urlencoding(REDIRECT_URI),
        )
    };
    let state_refusal = json!({
        "error": "invalid_request",
        "error_description": "state must be a single value of at most 1024 characters."
    });
    let scope_refusal = json!({
        "error": "invalid_scope",
        "error_description": "scope must be a space-delimited list of scope names."
    });
    for (extra, refusal) in [
        ("&state=a&state=b", &state_refusal),
        ("&state[x]=a", &state_refusal),
        ("&scope=mcp:read&scope=mcp:write", &scope_refusal),
        ("&scope[]=mcp:read", &scope_refusal),
    ] {
        let (status, _, reply) = send(&h.app, Method::GET, &authorize(extra), &[], None).await?;
        assert_eq!(
            (status, &reply),
            (StatusCode::BAD_REQUEST, refusal),
            "{extra}"
        );
    }
    let (status, _, reply) = send(
        &h.app,
        Method::GET,
        &authorize("&state=&resource=&scope="),
        &[],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{reply}");
    assert_eq!(reply["authorizationRequest"]["state"], json!(""));
    assert_eq!(reply["authorizationRequest"]["scopes"], json!(["mcp:read"]));
    // Who the client is comes first: a request without one is refused for that alone.
    let (_, _, reply) = send(
        &h.app,
        Method::GET,
        "/mcp/oauth/authorize?state=a&state=b",
        &[],
        None,
    )
    .await?;
    assert_eq!(reply["error_description"], json!("client_id is required."));
    Ok(())
}

/// A value as a form or query carries it.
fn urlencoding(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}
