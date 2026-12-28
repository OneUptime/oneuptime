//! Per-request HTTPS cookie attribute (`#14044`) and session client IP, device
//! metadata extraction/renewal, and `/sessions` User-Agent fallback (`#14043`).

use crate::common::{user, App, NoFetcher, TestResult, HOST, PROJECT, SECRET};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use ou_auth::account_mail::InMemoryAccountMailer;
use ou_auth::attempt_limits::AttemptLimits;
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::router::{
    build_identity_router, IdentityAppState, IdentityStore, PrivateResourceConfig,
    PrivateResourceKind, PrivateUserRecord,
};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_config::EnvSource;
use ou_security::{
    ClientIpResolver, IdentityRateLimit, IdentityRateLimitConfig, InMemoryRateLimitStore,
};
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

fn password() -> String {
    ["Transport", "Session", "Meta", "99"].join("-")
}

fn app_with_hops(
    protocol: HttpProtocol,
    trusted_proxy_hops: usize,
) -> Result<(axum::Router, Arc<ou_auth::testing::TwinStore>), Box<dyn std::error::Error>> {
    let config = AuthConfig::new(HOST, protocol, SECRET);
    let store = ou_auth::testing::store(&config);
    let limits = AttemptLimits::new(
        Arc::new(IdentityRateLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            IdentityRateLimitConfig::default(),
        )),
        ClientIpResolver::new(trusted_proxy_hops),
    );
    let state = IdentityAppState::new(
        config,
        store.clone(),
        Arc::new(InMemoryChallengeStore::new()),
        Arc::new(NoFetcher),
    )?
    .with_mailer(Arc::new(InMemoryAccountMailer::new()))
    .with_attempt_limits(limits);
    Ok((build_identity_router(Arc::new(state)), store))
}

async fn send(
    router: &axum::Router,
    req: Request<Body>,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let resp = router.clone().oneshot(req).await?;
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await?
        .to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, headers, value))
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(ToString::to_string)
        .collect()
}

async fn https_installation_host_sets_secure_cookies_and_custom_http_domain_omits_secure(
) -> TestResult {
    let (router, store) = app_with_hops(HttpProtocol::Https, 1)?;
    let sp_id = Uuid::new_v4().to_string();
    store.seed_private_resource(PrivateResourceConfig {
        resource_id: sp_id.clone(),
        kind: PrivateResourceKind::StatusPage,
        project_id: PROJECT.to_string(),
        name: "Customer Status".to_string(),
        public_url: "http://status.customer.example".to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
    });
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(&password(), &salt, SECRET)?;
    store
        .upsert_private_user(PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind: PrivateResourceKind::StatusPage,
            resource_id: sp_id.clone(),
            project_id: PROJECT.to_string(),
            email: "visitor@customer.example".to_string(),
            password_hash: hash,
            password_salt: Some(salt),
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;

    let login_body = json!({
        "data": {
            "statusPageId": sp_id,
            "email": "visitor@customer.example",
            "password": password(),
        }
    });

    // 1. Plain HTTP on a custom domain served by an HTTPS installation:
    // cookies MUST NOT carry `; Secure` so browsers send them back.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/status-page/login")
        .header(header::HOST, "status.customer.example")
        .header("x-forwarded-host", HOST) // Spoofed X-Forwarded-Host must be ignored
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&login_body)?))?;
    let (status, headers, _) = send(&router, req).await?;
    assert_eq!(status, StatusCode::OK);
    let custom_cookies = set_cookies(&headers);
    assert!(!custom_cookies.is_empty());
    assert!(
        custom_cookies.iter().all(|c| !c.contains("; Secure")),
        "custom HTTP domain must omit Secure: {custom_cookies:?}"
    );

    // 2. Same route on the installation's own host: MUST carry `; Secure`.
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/status-page/login")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&login_body)?))?;
    let (status, headers, _) = send(&router, req).await?;
    assert_eq!(status, StatusCode::OK);
    let install_cookies = set_cookies(&headers);
    assert!(!install_cookies.is_empty());
    assert!(
        install_cookies.iter().all(|c| c.contains("; Secure")),
        "installation HTTPS host must set Secure: {install_cookies:?}"
    );

    // 3. Logout on custom HTTP domain also emits matching non-Secure removals.
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/identity/status-page/logout/{sp_id}"))
        .header(header::HOST, "status.customer.example")
        .body(Body::empty())?;
    let (status, headers, _) = send(&router, req).await?;
    assert_eq!(status, StatusCode::OK);
    let logout_cookies = set_cookies(&headers);
    assert!(!logout_cookies.is_empty());
    assert!(logout_cookies.iter().all(|c| !c.contains("; Secure")));
    Ok(())
}

async fn forwarded_https_honors_trusted_proxy_hops_and_ignores_untrusted_headers() -> TestResult {
    // TRUSTED_PROXY_HOPS = 1: TLS-terminating proxy forwarding https sets Secure
    let (router_trusted, store_trusted) = app_with_hops(HttpProtocol::Http, 1)?;
    store_trusted
        .upsert_user(user("proxy@example.com", &password())?)
        .await?;
    let creds = json!({ "data": { "email": "proxy@example.com", "password": password() } });

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/login")
        .header(header::HOST, "status.customer.example")
        .header("x-forwarded-proto", "https, http")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&creds)?))?;
    let (status, headers, _) = send(&router_trusted, req).await?;
    assert_eq!(status, StatusCode::OK);
    let cookies = set_cookies(&headers);
    assert!(!cookies.is_empty());
    assert!(
        cookies.iter().all(|c| c.contains("; Secure")),
        "trusted proxy X-Forwarded-Proto: https must set Secure: {cookies:?}"
    );

    // TRUSTED_PROXY_HOPS = 0: X-Forwarded-Proto: https MUST be ignored
    let (router_untrusted, store_untrusted) = app_with_hops(HttpProtocol::Http, 0)?;
    store_untrusted
        .upsert_user(user("direct@example.com", &password())?)
        .await?;
    let creds = json!({ "data": { "email": "direct@example.com", "password": password() } });

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/login")
        .header(header::HOST, HOST)
        .header("x-forwarded-proto", "https")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&creds)?))?;
    let (status, headers, _) = send(&router_untrusted, req).await?;
    assert_eq!(status, StatusCode::OK);
    let cookies = set_cookies(&headers);
    assert!(!cookies.is_empty());
    assert!(
        cookies.iter().all(|c| !c.contains("; Secure")),
        "untrusted X-Forwarded-Proto must be ignored when TRUSTED_PROXY_HOPS=0: {cookies:?}"
    );
    Ok(())
}

async fn login_and_refresh_persist_trusted_client_ip_and_device_metadata() -> TestResult {
    let (router, store) = app_with_hops(HttpProtocol::Https, 1)?;
    let account = store
        .upsert_user(user("device@example.com", &password())?)
        .await?;

    let long_name = "M".repeat(140);
    let login_body = json!({
        "data": {
            "email": "device@example.com",
            "password": password(),
            "deviceBrowser": "Fallback Browser",
        },
        "deviceOS": "iOS 18",
    });

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/login")
        .header(header::HOST, HOST)
        .header("x-forwarded-for", "198.51.100.4, 203.0.113.77")
        .header("x-device-name", &long_name)
        .header("x-device-type", "mobile")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&login_body)?))?;
    let (status, _, body) = send(&router, req).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    let access_token = body["_miscData"]["accessToken"]
        .as_str()
        .ok_or("accessToken")?
        .to_string();
    let refresh_token = body["_miscData"]["refreshToken"]
        .as_str()
        .ok_or("refreshToken")?
        .to_string();

    // Verify DB/store row persisted truncated device metadata + trusted IP (last hop for hops=1).
    let sessions = store.list_user_sessions(&account.id).await?;
    assert_eq!(sessions.len(), 1);
    let s = &sessions[0];
    assert_eq!(s.ip_address.as_deref(), Some("203.0.113.77"));
    assert_eq!(s.device_name.as_deref(), Some("M".repeat(100).as_str()));
    assert_eq!(s.device_type.as_deref(), Some("mobile"));
    assert_eq!(s.device_os.as_deref(), Some("iOS 18"));
    assert_eq!(s.device_browser.as_deref(), Some("Fallback Browser"));

    // Verify GET /sessions returns exact fields and Cache-Control: no-store.
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/identity/sessions")
        .header(header::AUTHORIZATION, format!("Bearer {access_token}"))
        .body(Body::empty())?;
    let (status, headers, list) = send(&router, req).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(headers
        .get(header::CACHE_CONTROL)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.contains("no-store")));
    let item = &list["sessions"][0];
    assert_eq!(item["id"], s.id);
    assert_eq!(item["ipAddress"], "203.0.113.77");
    assert_eq!(item["deviceName"], "M".repeat(100));
    assert_eq!(item["deviceType"], "mobile");
    assert_eq!(item["deviceOS"], "iOS 18");
    assert_eq!(item["deviceBrowser"], "Fallback Browser");
    assert_eq!(item["isCurrentSession"], true);

    // Refresh updates IP and deviceOS while preserving untouched device fields.
    let refresh_body = json!({
        "refreshToken": refresh_token,
        "deviceOS": "iOS 18.2",
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/refresh-token")
        .header(header::HOST, HOST)
        .header("x-forwarded-for", "203.0.113.88")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&refresh_body)?))?;
    let (status, _, _) = send(&router, req).await?;
    assert_eq!(status, StatusCode::OK);

    let updated = store
        .find_session_by_id(&s.id)
        .await?
        .ok_or("updated session")?;
    assert_eq!(updated.ip_address.as_deref(), Some("203.0.113.88"));
    assert_eq!(updated.device_os.as_deref(), Some("iOS 18.2"));
    assert_eq!(
        updated.device_name.as_deref(),
        Some("M".repeat(100).as_str())
    );
    assert_eq!(updated.device_type.as_deref(), Some("mobile"));
    Ok(())
}

/// The email a link is asked for with says where the request came from, as the headers the server's
/// environment names tell it (`TRUSTED_GEO_*_HEADER`); a server that names none does not say.
async fn an_emailed_link_says_the_place_the_named_headers_tell() -> TestResult {
    let sends_email = [
        ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
        ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
        ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ("GLOBAL_EMAIL_FROM_EMAIL", "noreply@example.com"),
        ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
    ];
    let named = [
        ("TRUSTED_GEO_COUNTRY_HEADER", "CF-IPCountry"),
        ("TRUSTED_GEO_CITY_HEADER", "CF-IPCity"),
    ];
    for (email, headers, place) in [
        ("ada@example.com", &named[..], "Berlin, Germany"),
        ("grace@example.com", &[], ""),
    ] {
        let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
        config.environment = EnvSource::from_pairs(sends_email.iter().chain(headers).copied());
        let app = App::with_config(config)?;
        app.store.upsert_user(user(email, &password())?).await?;
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/identity/forgot-password")
            .header(header::CONTENT_TYPE, "application/json")
            .header("cf-ipcountry", "DE")
            .header("cf-ipcity", "Berlin")
            .body(Body::from(serde_json::to_vec(
                &json!({ "data": { "email": email } }),
            )?))?;
        let (status, _, answer) = app.send(request).await?;
        let answer = String::from_utf8_lossy(&answer);
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(app.outbox().await?.len(), 1);
        let places: Vec<String> = app
            .mailer
            .origins()
            .into_iter()
            .map(|origin| origin.request_location)
            .collect();
        assert_eq!(places, [place]);
    }
    Ok(())
}

async fn sessions_list_falls_back_to_user_agent_device_and_sorts_current_first() -> TestResult {
    let app = App::new()?;
    app.store
        .upsert_user(user("ua@example.com", &password())?)
        .await?;
    let creds = json!({ "data": { "email": "ua@example.com", "password": password() } });

    // Session 1: Chrome on macOS (no explicit device headers)
    let req1 = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/login")
        .header(header::HOST, HOST)
        .header(
            header::USER_AGENT,
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&creds)?))?;
    let (status, _, body1) = send(&app.router, req1).await?;
    assert_eq!(status, StatusCode::OK);
    let token1 = body1["_miscData"]["accessToken"]
        .as_str()
        .ok_or("token1")?
        .to_string();

    // Session 2: Untrusted custom UA (must never be echoed verbatim)
    let req2 = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/login")
        .header(header::HOST, HOST)
        .header(header::USER_AGENT, "<script>alert(1)</script> EvilBot/9")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&creds)?))?;
    let (status, _, _) = send(&app.router, req2).await?;
    assert_eq!(status, StatusCode::OK);

    // Ask as Session 1: Session 1 must come FIRST (`isCurrentSession: true`) with parsed UA fallback,
    // and Session 2 must have null browser/OS (never echoing the untrusted UA).
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/identity/sessions")
        .header(header::AUTHORIZATION, format!("Bearer {token1}"))
        .body(Body::empty())?;
    let (status, _, list) = send(&app.router, req).await?;
    assert_eq!(status, StatusCode::OK);
    let sessions = list["sessions"].as_array().ok_or("sessions array")?;
    assert_eq!(sessions.len(), 2);

    assert_eq!(sessions[0]["isCurrentSession"], true);
    assert_eq!(sessions[0]["deviceType"], "desktop");
    assert_eq!(sessions[0]["deviceOS"], "macOS");
    assert_eq!(sessions[0]["deviceBrowser"], "Chrome 131");

    assert_eq!(sessions[1]["isCurrentSession"], false);
    assert_eq!(sessions[1]["deviceType"], Value::Null);
    assert_eq!(sessions[1]["deviceOS"], Value::Null);
    assert_eq!(sessions[1]["deviceBrowser"], Value::Null);

    // Revoking session 2 returns revoked: true, isCurrentSession: false
    let other_id = sessions[1]["id"].as_str().ok_or("other id")?;
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/identity/sessions/{other_id}/revoke"))
        .header(header::AUTHORIZATION, format!("Bearer {token1}"))
        .body(Body::empty())?;
    let (status, _, rev) = send(&app.router, req).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(rev["revoked"], true);
    assert_eq!(rev["isCurrentSession"], false);
    Ok(())
}

ou_auth::twin_tests!(
    https_installation_host_sets_secure_cookies_and_custom_http_domain_omits_secure,
    forwarded_https_honors_trusted_proxy_hops_and_ignores_untrusted_headers,
    login_and_refresh_persist_trusted_client_ip_and_device_metadata,
    sessions_list_falls_back_to_user_agent_device_and_sorts_current_first,
    an_emailed_link_says_the_place_the_named_headers_tell,
);
