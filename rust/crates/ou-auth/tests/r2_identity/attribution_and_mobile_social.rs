//! Sign-up visitor marketing attribution (`#14045`) and mobile Google/Microsoft
//! OAuth PKCE & legacy hand-off (`#14046`).

use crate::common::{query_value, user, App, TestResult, HOST, SECRET};
use crate::oidc_checks::{
    start, Provider, Rs256, GOOGLE_KEYS, GOOGLE_TOKEN, MICROSOFT_KEYS, MICROSOFT_TOKEN,
};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use chrono::Utc;
use ou_auth::oidc::{
    GoogleSignInConfig, MicrosoftSignInConfig, MICROSOFT_CONSUMER_TENANT_ID,
    MOBILE_SSO_HAND_OFF_EXPIRED_ERROR, MOBILE_SSO_HAND_OFF_FAILED_ERROR,
};
use ou_auth::passkeys::challenge_keys;
use ou_auth::router::{GlobalAuthSettings, IdentityStore};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};
use std::sync::Arc;
use url::Url;

const GOOGLE_CALLBACK: &str = "/api/identity/google/callback";
const MICROSOFT_CALLBACK: &str = "/api/identity/microsoft/callback";

fn password() -> String {
    ["Attribution", "Mobile", "Social", "88"].join("-")
}

type SocialTestHarness = (App, Arc<Provider>, Rs256, Rs256);

fn social_app() -> Result<SocialTestHarness, Box<dyn std::error::Error>> {
    let idp = Arc::new(Provider::default());
    let google = Rs256::new("g1")?;
    let microsoft = Rs256::new("m1")?;
    idp.set(GOOGLE_KEYS, &google.jwks())?;
    idp.set(MICROSOFT_KEYS, &microsoft.jwks())?;

    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.google_sign_in = Some(GoogleSignInConfig {
        client_id: "google-client".to_string(),
        client_secret: "google-secret".to_string(),
        redirect_uri: format!("https://{HOST}/identity/google/callback"),
    });
    config.microsoft_sign_in = Some(MicrosoftSignInConfig {
        client_id: "microsoft-client".to_string(),
        client_secret: "microsoft-secret".to_string(),
        redirect_uri: format!("https://{HOST}/identity/microsoft/callback"),
    });
    let app = App::with_fetcher(config, idp.clone())?;
    Ok((app, idp, google, microsoft))
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .map(ToString::to_string)
        .collect()
}

fn parse_deep_link(headers: &HeaderMap) -> Result<Url, Box<dyn std::error::Error>> {
    let location = headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or("missing Location header")?;
    let url = Url::parse(location)?;
    assert_eq!(url.scheme(), "oneuptime", "{location}");
    assert_eq!(url.host_str(), Some("sso-callback"), "{location}");
    Ok(url)
}

async fn password_signup_persists_whitelisted_attribution_columns_and_drops_extra_keys(
) -> TestResult {
    // 1. Self-hosted immediate sign-up
    let app = App::new()?;
    // Seed an existing admin so this signup is a normal user.
    app.store
        .upsert_user(user("admin@example.com", &password())?)
        .await?;

    let payload = json!({
        "data": {
            "email": "utm-self@example.com",
            "name": "Self Hosted",
            "password": password(),
            "utmSource": "google",
            "utmMedium": "cpc",
            "utmCampaign": "wave1-launch",
            "utmTerm": "uptime monitoring",
            "utmContent": "hero-cta",
            "utmUrl": "https://oneuptime.com/pricing?utm_source=google",
            "utmId": "cid-100",
            "utmSourcePlatform": "google_ads",
            "utmCreativeFormat": "responsive",
            "utmMarketingTactic": "prospecting",
            "gadSource": "1",
            "gadCampaignId": "998877",
            "clickIds": {
                "gclid": "gclid-abc",
                "wbraid": "wbraid-1",
                "maliciousKey": "must-be-dropped",
            },
            "firstTouchAttribution": {
                "utmSource": "reddit",
                "landingUrl": "https://oneuptime.com/",
                "referrer": "https://reddit.com/",
                "timestamp": "2026-12-14T10:00:00Z",
                "clickIds": {
                    "rdt_cid": "rdt-42",
                    "badClick": "dropped",
                },
                "injectedKey": "dropped",
            }
        }
    });
    let (status, _, answer) = app.post("/api/identity/signup", payload).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let created = app.account("utm-self@example.com").await?;
    let attr = app
        .store
        .get_user_attribution(&created.id)
        .await?
        .ok_or("attribution persisted")?;

    assert_eq!(attr.utm.utm_source.as_deref(), Some("google"));
    assert_eq!(attr.utm.utm_medium.as_deref(), Some("cpc"));
    assert_eq!(attr.utm.utm_campaign.as_deref(), Some("wave1-launch"));
    assert_eq!(attr.utm.utm_term.as_deref(), Some("uptime monitoring"));
    assert_eq!(attr.utm.utm_content.as_deref(), Some("hero-cta"));
    assert_eq!(
        attr.utm.utm_url.as_deref(),
        Some("https://oneuptime.com/pricing?utm_source=google")
    );
    assert_eq!(attr.utm.utm_id.as_deref(), Some("cid-100"));
    assert_eq!(attr.utm.utm_source_platform.as_deref(), Some("google_ads"));
    assert_eq!(attr.utm.utm_creative_format.as_deref(), Some("responsive"));
    assert_eq!(
        attr.utm.utm_marketing_tactic.as_deref(),
        Some("prospecting")
    );
    assert_eq!(attr.utm.gad_source.as_deref(), Some("1"));
    assert_eq!(attr.utm.gad_campaign_id.as_deref(), Some("998877"));

    let clicks = attr.click_ids.ok_or("clickIds")?;
    assert_eq!(
        clicks.get("gclid").and_then(Value::as_str),
        Some("gclid-abc")
    );
    assert_eq!(
        clicks.get("wbraid").and_then(Value::as_str),
        Some("wbraid-1")
    );
    assert!(!clicks.contains_key("maliciousKey"));

    let ft = attr.first_touch.ok_or("firstTouch")?;
    assert_eq!(ft.get("utmSource").and_then(Value::as_str), Some("reddit"));
    assert!(!ft.contains_key("injectedKey"));
    let ft_clicks = ft
        .get("clickIds")
        .and_then(Value::as_object)
        .ok_or("ft clickIds")?;
    assert_eq!(
        ft_clicks.get("rdt_cid").and_then(Value::as_str),
        Some("rdt-42")
    );
    assert!(!ft_clicks.contains_key("badClick"));

    // 2. Cloud email-proved sign-up also persists attribution after answer.
    let cloud = App::cloud()?;
    let cloud_body = json!({
        "data": {
            "email": "utm-cloud@example.com",
            "name": "Cloud User",
            "password": password(),
            "utmSource": "linkedin",
            "clickIds": { "li_fat_id": "li-777" }
        }
    });
    let (status, _, _) = cloud.post("/api/identity/signup", cloud_body).await?;
    assert_eq!(status, StatusCode::OK);
    let _ = cloud.outbox().await?;
    let cloud_user = cloud.account("utm-cloud@example.com").await?;
    let cloud_attr = cloud
        .store
        .get_user_attribution(&cloud_user.id)
        .await?
        .ok_or("cloud attribution")?;
    assert_eq!(cloud_attr.utm.utm_source.as_deref(), Some("linkedin"));
    assert_eq!(
        cloud_attr
            .click_ids
            .as_ref()
            .and_then(|c| c.get("li_fat_id"))
            .and_then(Value::as_str),
        Some("li-777")
    );
    Ok(())
}

async fn social_signup_persists_attribution_from_cookie_and_ignores_corrupt_cookies() -> TestResult
{
    let (app, idp, google, microsoft) = social_app()?;
    // Seed an admin so social sign-up is past first-account check.
    app.store
        .upsert_user(user("admin@example.com", &password())?)
        .await?;

    // 1. Google signup with percent-encoded attribution cookie
    let started = start(&app, "/api/identity/google/sign-in").await?;
    let now = Utc::now().timestamp();
    let id_token = google.sign_as(
        "g1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "google-sub-1",
            "email": "google-utm@example.com",
            "email_verified": true,
            "hd": "example.com",
            "name": "Google User",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(GOOGLE_TOKEN, &json!({ "id_token": id_token }))?;

    let cookie_json = json!({
        "utm": { "utm_source": "google", "utm_campaign": "social-test" },
        "clickIds": { "gclid": "g-cookie-1", "extra": "drop" },
        "firstTouch": { "landingUrl": "https://oneuptime.com/start" }
    })
    .to_string();
    let encoded_attr =
        percent_encoding::utf8_percent_encode(&cookie_json, percent_encoding::NON_ALPHANUMERIC)
            .to_string();
    let combined_cookie = format!(
        "{}; oneuptime-sign-in-attribution={encoded_attr}",
        started.cookie
    );

    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{GOOGLE_CALLBACK}?code=code-1&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, combined_cookie)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/dashboard?signed_up_with=google")
    );
    assert!(set_cookies(&headers)
        .iter()
        .any(|c| c.starts_with("oneuptime-sign-in-attribution=;")));

    let google_user = app.account("google-utm@example.com").await?;
    let attr = app
        .store
        .get_user_attribution(&google_user.id)
        .await?
        .ok_or("google attribution")?;
    assert_eq!(attr.utm.utm_source.as_deref(), Some("google"));
    assert_eq!(attr.utm.utm_campaign.as_deref(), Some("social-test"));
    assert_eq!(
        attr.click_ids
            .as_ref()
            .and_then(|c| c.get("gclid"))
            .and_then(Value::as_str),
        Some("g-cookie-1")
    );

    // 2. Microsoft signup with corrupt attribution cookie still succeeds cleanly
    let started = start(&app, "/api/identity/microsoft/sign-in").await?;
    let id_token = microsoft.sign_as(
        "m1",
        &json!({
            "iss": format!("https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"),
            "aud": "microsoft-client",
            "sub": "ms-sub-1",
            "oid": "ms-oid-1",
            "tid": MICROSOFT_CONSUMER_TENANT_ID,
            "email": "ms-badcookie@example.com",
            "name": "MS User",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(MICROSOFT_TOKEN, &json!({ "id_token": id_token }))?;
    let combined = format!(
        "{}; oneuptime-sign-in-attribution=not-valid-json",
        started.cookie
    );
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{MICROSOFT_CALLBACK}?code=code-1&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, combined)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        headers.get(header::LOCATION).and_then(|v| v.to_str().ok()),
        Some("/dashboard?signed_up_with=microsoft")
    );
    let ms_user = app.account("ms-badcookie@example.com").await?;
    assert!(app.store.get_user_attribution(&ms_user.id).await?.is_none());
    Ok(())
}

async fn mobile_google_and_microsoft_pkce_hand_off_exchanges_for_session() -> TestResult {
    let (app, idp, google, microsoft) = social_app()?;
    app.store
        .upsert_user(user("mobile-user@example.com", &password())?)
        .await?;

    let verifier = "v".repeat(64);
    let challenge = challenge_keys::sha256_b64url(&verifier);
    let app_state = "s".repeat(48);

    // 1. Mobile Google PKCE flow -> deep link code -> /mobile-sso-exchange
    let start_uri = format!(
        "/api/identity/google/sign-in?mobile=true&codeChallenge={challenge}&codeChallengeMethod=S256&state={app_state}"
    );
    let started = start(&app, &start_uri).await?;
    let now = Utc::now().timestamp();
    let id_token = google.sign_as(
        "g1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "g-mob-1",
            "email": "mobile-user@example.com",
            "email_verified": true,
            "hd": "example.com",
            "name": "Mobile User",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(GOOGLE_TOKEN, &json!({ "id_token": id_token }))?;

    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{GOOGLE_CALLBACK}?code=code-1&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let cookies = set_cookies(&headers);
    assert!(
        !cookies.iter().any(|c| c.starts_with("user-token=")),
        "mobile callback must not set web session cookies: {cookies:?}"
    );
    let deep_link = parse_deep_link(&headers)?;
    let code = query_value(deep_link.as_str(), "code")?;
    assert_eq!(query_value(deep_link.as_str(), "state")?, app_state);

    let (status, _, exchanged) = app
        .post(
            "/api/identity/mobile-sso-exchange",
            json!({ "code": code, "codeVerifier": verifier, "state": app_state }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{exchanged}");
    assert_eq!(exchanged["email"], "mobile-user@example.com");
    assert!(exchanged["accessToken"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));
    assert!(exchanged["refreshToken"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    // 2. Mobile Microsoft PKCE flow -> deep link code -> /mobile-sso-exchange
    let start_uri = format!(
        "/api/identity/microsoft/sign-in?mobile=true&codeChallenge={challenge}&codeChallengeMethod=S256&state={app_state}"
    );
    let started = start(&app, &start_uri).await?;
    let id_token = microsoft.sign_as(
        "m1",
        &json!({
            "iss": format!("https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"),
            "aud": "microsoft-client",
            "sub": "m-mob-1",
            "oid": "m-mob-oid-1",
            "tid": MICROSOFT_CONSUMER_TENANT_ID,
            "email": "mobile-user@example.com",
            "name": "Mobile User",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(MICROSOFT_TOKEN, &json!({ "id_token": id_token }))?;

    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{MICROSOFT_CALLBACK}?code=code-1&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let deep_link = parse_deep_link(&headers)?;
    let code = query_value(deep_link.as_str(), "code")?;
    let (status, _, exchanged) = app
        .post(
            "/api/identity/mobile-sso-exchange",
            json!({ "code": code, "codeVerifier": verifier, "state": app_state }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{exchanged}");
    assert_eq!(exchanged["email"], "mobile-user@example.com");
    Ok(())
}

async fn mobile_social_legacy_without_pkce_redirects_with_session_tokens() -> TestResult {
    let (app, idp, google, _microsoft) = social_app()?;
    app.store
        .upsert_user(user("legacy-mobile@example.com", &password())?)
        .await?;

    let started = start(&app, "/api/identity/google/sign-in?mobile=true").await?;
    let now = Utc::now().timestamp();
    let id_token = google.sign_as(
        "g1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "g-leg-1",
            "email": "legacy-mobile@example.com",
            "email_verified": true,
            "hd": "example.com",
            "name": "Legacy Mobile",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(GOOGLE_TOKEN, &json!({ "id_token": id_token }))?;

    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{GOOGLE_CALLBACK}?code=code-1&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let deep_link = parse_deep_link(&headers)?;
    assert_eq!(
        query_value(deep_link.as_str(), "email")?,
        "legacy-mobile@example.com"
    );
    assert!(!query_value(deep_link.as_str(), "accessToken")?.is_empty());
    assert!(!query_value(deep_link.as_str(), "refreshToken")?.is_empty());
    Ok(())
}

async fn mobile_social_errors_redirect_to_app_deep_link() -> TestResult {
    // 1. Provider not offered with ?mobile=true -> deep link error
    let unconfigured = App::new()?;
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/identity/google/sign-in?mobile=true")
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, headers, _) = unconfigured.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let url = parse_deep_link(&headers)?;
    assert_eq!(
        query_value(url.as_str(), "error")?,
        "Sign in with Google is not available."
    );

    // 2. Invalid PKCE params on start -> sso_mobile_sign_in_failed deep link
    let (app, idp, google, _microsoft) = social_app()?;
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/identity/google/sign-in?mobile=true&codeChallenge=bad&codeChallengeMethod=plain&state=short")
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let url = parse_deep_link(&headers)?;
    assert_eq!(
        query_value(url.as_str(), "error")?,
        MOBILE_SSO_HAND_OFF_FAILED_ERROR
    );

    // 3. Cancelled at provider with mobile state cookie -> deep link error
    let started = start(&app, "/api/identity/google/sign-in?mobile=true").await?;
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{GOOGLE_CALLBACK}?error=access_denied&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let url = parse_deep_link(&headers)?;
    assert_eq!(
        query_value(url.as_str(), "error")?,
        "Sign in was cancelled."
    );

    // 4. Blocked account at callback with mobile state cookie -> deep link error
    let mut blocked = user("blocked-mobile@example.com", &password())?;
    blocked.is_blocked = true;
    app.store.upsert_user(blocked).await?;
    let started = start(&app, "/api/identity/google/sign-in?mobile=true").await?;
    let now = Utc::now().timestamp();
    let id_token = google.sign_as(
        "g1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "g-blk",
            "email": "blocked-mobile@example.com",
            "email_verified": true,
            "hd": "example.com",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(GOOGLE_TOKEN, &json!({ "id_token": id_token }))?;
    let req = Request::builder()
        .method(Method::GET)
        .uri(format!(
            "{GOOGLE_CALLBACK}?code=code-1&state={}",
            started.state
        ))
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let url = parse_deep_link(&headers)?;
    assert_eq!(query_value(url.as_str(), "error")?, "Account blocked.");

    // 5. Reused/expired PKCE flow on callback -> sso_mobile_hand_off_expired deep link
    app.store
        .upsert_user(user("ok-mobile@example.com", &password())?)
        .await?;
    let verifier = "x".repeat(64);
    let challenge = challenge_keys::sha256_b64url(&verifier);
    let state_param = "y".repeat(48);
    let started = start(
        &app,
        &format!(
            "/api/identity/google/sign-in?mobile=true&codeChallenge={challenge}&codeChallengeMethod=S256&state={state_param}"
        ),
    )
    .await?;
    let id_token = google.sign_as(
        "g1",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "g-ok",
            "email": "ok-mobile@example.com",
            "email_verified": true,
            "hd": "example.com",
            "nonce": started.nonce,
            "exp": now + 300,
        }),
    )?;
    idp.set(GOOGLE_TOKEN, &json!({ "id_token": id_token }))?;
    // First callback consumes flow; replaying same state cookie hits expired flow.
    let cb_uri = format!("{GOOGLE_CALLBACK}?code=code-1&state={}", started.state);
    let req1 = Request::builder()
        .method(Method::GET)
        .uri(&cb_uri)
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (st1, _, _) = app.send(req1).await?;
    assert_eq!(st1, StatusCode::FOUND);
    let req2 = Request::builder()
        .method(Method::GET)
        .uri(&cb_uri)
        .header(header::HOST, HOST)
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (st2, headers2, _) = app.send(req2).await?;
    assert_eq!(st2, StatusCode::FOUND);
    let url2 = parse_deep_link(&headers2)?;
    assert_eq!(
        query_value(url2.as_str(), "error")?,
        MOBILE_SSO_HAND_OFF_EXPIRED_ERROR
    );

    // 6. SSO required on start with ?mobile=true -> deep link error
    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..Default::default()
    });
    let req = Request::builder()
        .method(Method::GET)
        .uri("/api/identity/microsoft/sign-in?mobile=true")
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(req).await?;
    assert_eq!(status, StatusCode::FOUND);
    let url = parse_deep_link(&headers)?;
    assert_eq!(
        query_value(url.as_str(), "error")?,
        "Sign in with SSO instead."
    );
    Ok(())
}

ou_auth::twin_tests!(
    password_signup_persists_whitelisted_attribution_columns_and_drops_extra_keys,
    social_signup_persists_attribution_from_cookie_and_ignores_corrupt_cookies,
    mobile_google_and_microsoft_pkce_hand_off_exchanges_for_session,
    mobile_social_legacy_without_pkce_redirects_with_session_tokens,
    mobile_social_errors_redirect_to_app_deep_link,
);
