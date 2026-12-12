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
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REDIRECT_URI: &str = "http://127.0.0.1:9000/cb";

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
    let cfg = McpOAuthConfig::new("https", "mcp.oneuptime.test", "test-signing-key");
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1000));
    let live = Arc::new(InMemoryLiveAccessChecker::new());
    live.upsert("proj-1", member("user-1"));
    live.upsert("proj-1", member("user-2"));
    let oauth = Arc::new(McpOAuthServer::new(
        cfg,
        Arc::new(CimdResolver::new()),
        live.clone(),
        Arc::new(McpRateLimiter::new(cache)),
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
    let reg = h.state.oauth.register_client(RegisterClientRequest {
        client_name: "Flow Client".to_string(),
        redirect_uris: vec![REDIRECT_URI.to_string()],
        token_endpoint_auth_method: Some(ClientAuthMethod::None),
    })?;
    let verifier = "v".repeat(50);
    let pending = h
        .state
        .oauth
        .start_authorization(
            AuthorizeParams {
                response_type: "code".to_string(),
                client_id: reg.client_id.clone(),
                redirect_uri: REDIRECT_URI.to_string(),
                code_challenge: Pkce::compute_challenge(&verifier),
                code_challenge_method: "S256".to_string(),
                scope: Some(scope.to_string()),
                state: Some("st".to_string()),
                resource: None,
            },
            Utc::now(),
        )
        .await?;
    Ok((reg.client_id, verifier, pending.request_id))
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
        json!("Flow Client")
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
            TokenEndpointParams {
                grant_type: "authorization_code".to_string(),
                code: Some(code),
                redirect_uri: Some(REDIRECT_URI.to_string()),
                code_verifier: Some(verifier),
                refresh_token: None,
                client_id: Some(client_id),
                client_secret: None,
                resource: None,
            },
            None,
            Utc::now(),
        )
        .await?;
    let principal = h
        .state
        .oauth
        .authenticate_access_token(&tokens.access_token, Utc::now())
        .await
        .map_err(|c| c.error_description)?;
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
                scope: Some(scope.to_string()),
                state: None,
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
