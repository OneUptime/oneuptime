//! What renewing a status page's, dashboard's or form's session answers
//! when Node's would refuse it (#14011): the refresh token is read from the
//! page's own cookie only; each refusal ends the session it names where
//! Node's does, for Node's reason, takes the page's session cookies away,
//! and says why in Node's words for that page. The `Set-Cookie` lines here
//! are those Node's `endRefresh`, `removeDashboardPrivateUserCookies` and
//! `removeFormPrivateUserCookies` wrote, over HTTP.

use crate::common::{App, TestResult, HOST, SECRET};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use chrono::{Duration, Utc};
use ou_auth::crypto_tokens::{cookie_names, JsonWebToken, PasswordHash};
use ou_auth::router::{
    IdentityStore, PrivateResourceConfig, PrivateResourceDetails, PrivateResourceKind,
    PrivateUserRecord,
};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Map, Value};

const ADA: &str = "ada@example.com";
const PAGE: &str = "7a2c9d3f-1e2b-4c3d-8e9f-0a1b2c3d4e5f";
const OTHER_PAGE: &str = "2d3e4f5a-6b7c-4d8e-9f0a-1b2c3d4e5f6a";
const DASHBOARD: &str = "8b3d0e4a-2f3c-4d4e-9f0a-1b2c3d4e5f60";
const PAGE_PROJECT: &str = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";
const PAGE_USER: &str = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2e";
const OTHER_PAGE_USER: &str = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2f";
const DASHBOARD_USER: &str = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d30";
const FORM: &str = "9c4e1f5b-3a4d-4e5f-8a1b-2c3d4e5f6071";
const FORM_USER: &str = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d31";
const EXPIRES: &str = "Expires=Thu, 01 Jan 1970 00:00:00 GMT";
const EXPIRED: &str = "Session expired. Please sign in again.";
const ENDED: &str = "Your session has ended. Sign in again.";

fn password() -> String {
    ["Private", "Refresh", "Password", "5"].join("-")
}

/// A server over HTTP, as Node's probe was.
fn app() -> Result<App, Box<dyn std::error::Error>> {
    App::with_config(AuthConfig::new(HOST, HttpProtocol::Http, SECRET))
}

/// `kind`'s `resource_id`, which signs its visitors in with a password,
/// and its private user `user_id` at `ADA`.
async fn seed(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    user_id: &str,
) -> TestResult {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource_id.to_string(),
        project_id: PAGE_PROJECT.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
        public_url: "https://pages.example.com/".to_string(),
        name: "Acme".to_string(),
    });
    let salt = PasswordHash::generate_salt();
    let user = PrivateUserRecord {
        id: user_id.to_string(),
        kind,
        resource_id: resource_id.to_string(),
        project_id: PAGE_PROJECT.to_string(),
        email: ADA.to_string(),
        password_hash: PasswordHash::hash(&password(), &salt, SECRET)?,
        password_salt: Some(salt),
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    app.store.upsert_private_user(user).await?;
    Ok(())
}

/// Where `kind`'s route `name` is, for `resource_id`.
fn route(kind: PrivateResourceKind, name: &str, resource_id: &str) -> String {
    match (kind, name) {
        (PrivateResourceKind::StatusPage, "login") => "/status-page/login".to_string(),
        (PrivateResourceKind::StatusPage, _) => format!("/status-page/{name}/{resource_id}"),
        (PrivateResourceKind::Dashboard, _) => {
            format!("/api/dashboard/private-user/{name}/{resource_id}")
        }
        (PrivateResourceKind::Form, _) => format!("/api/form/private-user/{name}/{resource_id}"),
    }
}

/// The cookie `kind`'s `resource_id` keeps its refresh token in.
fn refresh_cookie(kind: PrivateResourceKind, resource_id: &str) -> String {
    match kind {
        PrivateResourceKind::StatusPage => {
            cookie_names::status_page_refresh_token_cookie(resource_id)
        }
        PrivateResourceKind::Dashboard => {
            cookie_names::dashboard_private_user_refresh_token_cookie(resource_id)
        }
        PrivateResourceKind::Form => {
            cookie_names::form_private_user_refresh_token_cookie(resource_id)
        }
    }
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    let values = headers.get_all(header::SET_COOKIE).iter();
    let values = values.filter_map(|value| value.to_str().ok());
    values.map(ToString::to_string).collect()
}

/// The refresh token `cookies` give a visitor of `kind`'s `resource_id`.
fn token_given(cookies: &[String], kind: PrivateResourceKind, resource_id: &str) -> Option<String> {
    let prefix = format!("{}=", refresh_cookie(kind, resource_id));
    cookies.iter().find_map(|cookie| {
        let pair = cookie.split(';').next()?;
        pair.strip_prefix(&prefix).map(ToString::to_string)
    })
}

/// Signs Ada in to `kind`'s `resource_id`: the refresh token its cookie
/// holds, and its session's id.
async fn sign_in(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<(String, String), Box<dyn std::error::Error>> {
    let mut data = json!({ "email": ADA, "password": password() });
    if kind == PrivateResourceKind::StatusPage {
        data["statusPageId"] = json!(resource_id);
    }
    let login = route(kind, "login", resource_id);
    let (status, headers, answer) = app.post(&login, json!({ "data": data })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let token = token_given(&set_cookies(&headers), kind, resource_id);
    let token = token.ok_or("no refresh token cookie")?;
    let session = app.store.find_live_private_session(kind, &token).await?;
    Ok((token, session.ok_or("no session")?.id))
}

/// Asks `kind`'s `resource_id` to renew, sending `cookies` and `body`.
async fn refresh(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    cookies: Option<&str>,
    body: Value,
) -> Result<(StatusCode, Vec<String>, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(route(kind, "refresh-token", resource_id))
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(cookies) = cookies {
        request = request.header(header::COOKIE, cookies);
    }
    let request = request.body(Body::from(serde_json::to_vec(&body)?))?;
    let (status, headers, bytes) = app.send(request).await?;
    Ok((
        status,
        set_cookies(&headers),
        serde_json::from_slice(&bytes)?,
    ))
}

/// `token` in `kind`'s `resource_id`'s refresh token cookie.
fn sent(kind: PrivateResourceKind, resource_id: &str, token: &str) -> String {
    format!("{}={token}", refresh_cookie(kind, resource_id))
}

fn refused(message: &str) -> (StatusCode, Value) {
    (StatusCode::UNAUTHORIZED, json!({ "message": message }))
}

/// Each refusal takes the page's session cookies away as Node's does, and
/// says why in Node's words for that page. Before, nothing was taken away,
/// and every page was told "Signed out." or "Session expired.".
#[tokio::test]
async fn a_refused_private_refresh_takes_the_pages_cookies_away() -> TestResult {
    let app = app()?;
    let lax = |name: String| format!("{name}=; Path=/; {EXPIRES}; SameSite=Lax");
    let strict = |name: String, path: &str| {
        format!("{name}=; Path={path}; {EXPIRES}; HttpOnly; SameSite=Strict")
    };
    let status_page = vec![
        lax(format!("user-token-{PAGE}")),
        lax(format!("user-refresh-token-{PAGE}")),
    ];
    let dashboard_api = "/public-dashboard-api";
    let dashboard = vec![
        strict(
            format!("dashboard-private-user-token-{PAGE}"),
            dashboard_api,
        ),
        strict(
            format!("dashboard-private-user-refresh-token-{PAGE}"),
            dashboard_api,
        ),
        strict(
            format!("dashboard-private-user-sign-out-{PAGE}"),
            &format!("{dashboard_api}/private-user/logout/{PAGE}"),
        ),
    ];
    let form = vec![
        strict(format!("form-private-user-token-{PAGE}"), "/api/form"),
        strict(
            format!("form-private-user-refresh-token-{PAGE}"),
            "/api/form",
        ),
        strict(
            format!("form-private-user-sign-out-{PAGE}"),
            &format!("/api/form/private-user/logout/{PAGE}"),
        ),
    ];
    let pages = [
        (
            PrivateResourceKind::StatusPage,
            status_page,
            "You are signed out. Please sign in again.",
        ),
        (
            PrivateResourceKind::Dashboard,
            dashboard,
            "You are signed out. Sign in to view this dashboard.",
        ),
        (
            PrivateResourceKind::Form,
            form,
            "You are signed out. Sign in to open this form.",
        ),
    ];
    for (kind, removed, signed_out) in pages {
        let (status, cookies, answer) = refresh(&app, kind, PAGE, None, json!({})).await?;
        assert_eq!((status, answer), refused(signed_out), "{kind:?}");
        assert_eq!(cookies, removed, "{kind:?}");
    }
    Ok(())
}

/// A status page's visitor who has entered its master password is answered
/// `{}` when nothing renews, as Node's `respondWithMasterPasswordAccess`
/// answers, so the page stays open to them; its session cookies are still
/// taken away. Another page's master password, or another kind of signed
/// payload, is none.
#[tokio::test]
async fn a_visitor_with_the_master_password_is_answered_empty() -> TestResult {
    let app = app()?;
    let kind = PrivateResourceKind::StatusPage;
    app.store
        .seed_private_resource_details(PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: PAGE.to_string(),
                project_id: PAGE_PROJECT.to_string(),
                require_sign_in: false,
                allow_password_sign_in: false,
                allow_magic_link_sign_in: false,
                public_url: "https://pages.example.com/".to_string(),
                name: "Acme".to_string(),
            },
            is_archived: false,
            has_master_password: true,
            ip_allowlist: Vec::new(),
            logo_url: None,
            smtp_config_id: None,
        });
    let key = &app.state.config.token_signing_key;
    let valid_pwv = ou_crypto::credential_version_tag(
        key.active_key(),
        "status-page-master-password-v1",
        PAGE,
        "seeded-master-password",
    );
    let entered = |page: &str, kind: &str, pwv: Option<&str>| -> Result<String, AuthError> {
        let mut payload = Map::new();
        payload.insert("statusPageId".to_string(), json!(page));
        payload.insert("type".to_string(), json!(kind));
        if let Some(pwv) = pwv {
            payload.insert("pwv".to_string(), json!(pwv));
        }
        JsonWebToken::sign_json_payload(key, payload, 3600, None)
    };
    let cookie_name = cookie_names::status_page_master_password_cookie(PAGE);
    let cookie = |token: String| format!("{cookie_name}={token}");

    let master = cookie(entered(
        PAGE,
        "status-page-master-password",
        Some(&valid_pwv),
    )?);
    let (status, cookies, answer) = refresh(&app, kind, PAGE, Some(&master), json!({})).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(cookies.len(), 2, "{cookies:?}");

    let others = [
        entered(OTHER_PAGE, "status-page-master-password", Some(&valid_pwv))?,
        entered(PAGE, "dashboard-master-password", Some(&valid_pwv))?,
        entered(PAGE, "status-page-master-password", None)?,
        entered(PAGE, "status-page-master-password", Some("rotated-pwv"))?,
        "not-a-signed-payload".to_string(),
    ];
    for token in others {
        let sent = cookie(token);
        let (status, _, answer) = refresh(&app, kind, PAGE, Some(&sent), json!({})).await?;
        let signed_out = "You are signed out. Please sign in again.";
        assert_eq!((status, answer), refused(signed_out), "{sent}");
    }
    Ok(())
}

/// Each refusal ends the session it names where Node's does, for Node's
/// reason: one sent to another page's route, and a status page's that has
/// expired. A dashboard's that has expired is only not found, as Node's
/// does not find it. The body's refresh token is not read.
async fn private_sessions_are_refused_and_ended_as_nodes_are() -> TestResult {
    let app = app()?;
    let kind = PrivateResourceKind::StatusPage;
    seed(&app, kind, PAGE, PAGE_USER).await?;
    seed(&app, kind, OTHER_PAGE, OTHER_PAGE_USER).await?;

    let (token, _) = sign_in(&app, kind, PAGE).await?;
    let elsewhere = sent(kind, OTHER_PAGE, &token);
    let (status, _, answer) = refresh(&app, kind, OTHER_PAGE, Some(&elsewhere), json!({})).await?;
    assert_eq!((status, answer), refused(EXPIRED));
    assert!(app
        .store
        .find_live_private_session(kind, &token)
        .await?
        .is_none());

    let (token, session) = sign_in(&app, kind, PAGE).await?;
    let past = Utc::now() - Duration::minutes(1);
    app.store.set_private_session_expiry(kind, &session, past);
    let own = sent(kind, PAGE, &token);
    let (status, _, answer) = refresh(&app, kind, PAGE, Some(&own), json!({})).await?;
    assert_eq!((status, answer), refused(EXPIRED));
    assert!(app
        .store
        .find_live_private_session(kind, &token)
        .await?
        .is_none());

    let (token, _) = sign_in(&app, kind, PAGE).await?;
    let body = json!({ "refreshToken": token });
    let (status, _, answer) = refresh(&app, kind, PAGE, None, body).await?;
    assert_eq!(
        (status, answer),
        refused("You are signed out. Please sign in again.")
    );

    // Its visitor gone: Node's tables end their sessions with them, so what
    // is left to renew is a session ended; with no such tables, the visitor
    // is found gone.
    app.store.remove_private_user(PAGE_USER);
    let own = sent(kind, PAGE, &token);
    let (status, _, answer) = refresh(&app, kind, PAGE, Some(&own), json!({})).await?;
    let words = if app.store.postgres().is_some() {
        EXPIRED
    } else {
        "Account no longer exists."
    };
    assert_eq!((status, answer), refused(words));

    let kind = PrivateResourceKind::Dashboard;
    seed(&app, kind, DASHBOARD, DASHBOARD_USER).await?;
    let (token, session) = sign_in(&app, kind, DASHBOARD).await?;
    app.store.set_private_session_expiry(kind, &session, past);
    let own = sent(kind, DASHBOARD, &token);
    let (status, cookies, answer) = refresh(&app, kind, DASHBOARD, Some(&own), json!({})).await?;
    assert_eq!((status, answer), refused(ENDED));
    assert_eq!(cookies.len(), 3, "{cookies:?}");
    assert!(app
        .store
        .find_live_private_session(kind, &token)
        .await?
        .is_some());

    let (token, _) = sign_in(&app, kind, DASHBOARD).await?;
    let own = sent(kind, DASHBOARD, &token);
    let (status, _, answer) = refresh(&app, kind, DASHBOARD, Some(&own), json!({})).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({ "email": ADA })));

    // Signed out as it was renewed: it has ended.
    let (token, _) = sign_in(&app, kind, DASHBOARD).await?;
    app.store.end_sessions_before_renewal("User logout");
    let own = sent(kind, DASHBOARD, &token);
    let (status, _, answer) = refresh(&app, kind, DASHBOARD, Some(&own), json!({})).await?;
    assert_eq!((status, answer), refused(ENDED));
    Ok(())
}

/// A visitor's token sent twice, as two tabs that open at once send it, is
/// given the same session each time, on a status page, a dashboard and a
/// form alike. Once the token they were given has been renewed itself, the
/// one before it is spent.
async fn a_visitors_token_sent_twice_is_given_the_same_session() -> TestResult {
    let app = app()?;
    for (kind, id, visitor) in [
        (PrivateResourceKind::StatusPage, PAGE, PAGE_USER),
        (PrivateResourceKind::Dashboard, DASHBOARD, DASHBOARD_USER),
        (PrivateResourceKind::Form, FORM, FORM_USER),
    ] {
        seed(&app, kind, id, visitor).await?;
        let (token, session) = sign_in(&app, kind, id).await?;
        let own = sent(kind, id, &token);
        let (first, second) = tokio::join!(
            refresh(&app, kind, id, Some(&own), json!({})),
            refresh(&app, kind, id, Some(&own), json!({})),
        );
        let later = refresh(&app, kind, id, Some(&own), json!({})).await;
        let mut given = Vec::new();
        for answered in [first, second, later] {
            let (status, cookies, answer) = answered?;
            assert_eq!(status, StatusCode::OK, "{kind:?}: {answer}");
            given.push(token_given(&cookies, kind, id).ok_or("no refresh token cookie")?);
        }
        let renewed = given.first().ok_or("not renewed")?;
        assert_ne!(renewed, &token);
        assert!(
            given.iter().all(|one| one == renewed),
            "{kind:?}: {given:?}"
        );
        let live = app.store.find_live_private_session(kind, renewed).await?;
        assert_eq!(live.ok_or("not live")?.id, session, "{kind:?}");

        let next = sent(kind, id, renewed);
        let (status, _, answer) = refresh(&app, kind, id, Some(&next), json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?}: {answer}");
        let (status, _, _) = refresh(&app, kind, id, Some(&own), json!({})).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{kind:?}");
    }
    Ok(())
}

/// Asks `kind`'s `PAGE` to sign the browser holding `cookies` out.
async fn sign_out(
    app: &App,
    kind: PrivateResourceKind,
    cookies: &str,
) -> Result<(StatusCode, Vec<String>, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(route(kind, "logout", PAGE))
        .header(header::COOKIE, cookies)
        .body(Body::empty())?;
    let (status, headers, bytes) = app.send(request).await?;
    Ok((
        status,
        set_cookies(&headers),
        serde_json::from_slice(&bytes)?,
    ))
}

/// An address that names no page, dashboard or form has no cookies to take away: renewing and
/// signing out there set none, whatever it says instead.
#[tokio::test]
async fn an_address_that_names_no_page_sets_no_cookie() -> TestResult {
    let app = app()?;
    for kind in [
        PrivateResourceKind::StatusPage,
        PrivateResourceKind::Dashboard,
        PrivateResourceKind::Form,
    ] {
        for name in ["refresh-token", "logout"] {
            let asked = route(kind, name, "no%20page%20of%20ours");
            let (_, headers, _) = app.post(&asked, json!({})).await?;
            let cookies = set_cookies(&headers);
            assert!(cookies.is_empty(), "{asked}: {cookies:?}");
        }
    }
    Ok(())
}

/// A visitor's sign-out ends the session its refresh token names, though the
/// browser has no sign-out cookie any more, and takes a status page's master
/// password away with the session. It says so only when it ended it, and
/// never ends another page's.
async fn a_visitors_sign_out_ends_their_session() -> TestResult {
    let kinds = [
        (PrivateResourceKind::StatusPage, PAGE_USER),
        (PrivateResourceKind::Dashboard, OTHER_PAGE_USER),
        (PrivateResourceKind::Form, DASHBOARD_USER),
    ];
    let app = app()?;
    for (kind, user) in kinds {
        seed(&app, kind, PAGE, user).await?;
        let (token, _) = sign_in(&app, kind, PAGE).await?;
        let is_live = || app.store.find_live_private_session(kind, &token);
        let cookies = sent(kind, PAGE, &token);

        app.store.simulate_session_revocation_outage(true);
        let (status, removed, answer) = sign_out(&app, kind, &cookies).await?;
        app.store.simulate_session_revocation_outage(false);
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{kind:?} {answer}");
        let refresh = format!("{}=;", refresh_cookie(kind, PAGE));
        assert!(removed.iter().any(|c| c.starts_with(&refresh)), "{kind:?}");
        assert!(is_live().await?.is_some(), "{kind:?}");

        let (status, removed, answer) = sign_out(&app, kind, &cookies).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?} {answer}");
        assert!(is_live().await?.is_none(), "{kind:?}");
        let master = format!(
            "{}=;",
            cookie_names::status_page_master_password_cookie(PAGE)
        );
        let is_removed = removed.iter().any(|cookie| cookie.starts_with(&master));
        assert_eq!(is_removed, kind == PrivateResourceKind::StatusPage);
    }

    // The refresh token of another page, in this page's cookie, ends nothing.
    let kind = PrivateResourceKind::StatusPage;
    seed(
        &app,
        kind,
        OTHER_PAGE,
        "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d31",
    )
    .await?;
    let (token, _) = sign_in(&app, kind, OTHER_PAGE).await?;
    let (status, _, answer) = sign_out(&app, kind, &sent(kind, PAGE, &token)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app
        .store
        .find_live_private_session(kind, &token)
        .await?
        .is_some());
    Ok(())
}

ou_auth::twin_tests!(
    a_visitors_token_sent_twice_is_given_the_same_session,
    private_sessions_are_refused_and_ended_as_nodes_are,
    a_visitors_sign_out_ends_their_session,
);
