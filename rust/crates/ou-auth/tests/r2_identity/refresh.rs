//! What renewing a session answers when Node's would refuse it, and how
//! long a session may last (#14011). Each refusal takes away every cookie
//! the browser sent (`CookieUtil.removeAllCookies`) and ends the session it
//! names for Node's reason; a session the server's lengths have ended is
//! refused in Node's words (`SessionEndedException`). The `Set-Cookie`
//! lines here are those Node's `removeAllCookies` wrote for the same
//! cookies, over HTTP.

use crate::common::{user, App, Idp, TestResult, HOST, PROJECT, SECRET};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_auth::crypto_tokens::{cookie_names, DecodeOptions, JsonWebToken};
use ou_auth::router::{build_identity_router, IdentityStore, SessionTimes};
use ou_auth::session_length::{SessionLengthRule, SessionLengthSource, SessionLengths};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Value};
use std::sync::Arc;

const ADA: &str = "ada@example.com";
const PAGE: &str = "7a2c9d3f-1e2b-4c3d-8e9f-0a1b2c3d4e5f";
const EXPIRED: &str = "Session expired. Please sign in again.";
const LASTED: &str = "Your sign-in has lasted as long as this server allows. Please sign in again.";
const INACTIVE: &str = "You were signed out after a period without activity. Please sign in again.";

fn password() -> String {
    ["Refresh", "Refusal", "Password", "3"].join("-")
}

/// The server's session lengths, as its Enterprise Edition sets them.
#[derive(Debug)]
struct Lengths(Option<SessionLengths>);

#[async_trait]
impl SessionLengthSource for Lengths {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        Ok(self.0)
    }
}

/// Session lengths that cannot be read.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl SessionLengthSource for Unreadable {
    async fn user_session_lengths(&self) -> Result<Option<SessionLengths>, AuthError> {
        let refusal = "The session lengths could not be read.".to_string();
        Err(AuthError::ServiceUnavailable(refusal))
    }
}

/// `app`'s server, over its store, with its session lengths from `source`.
fn with_source(app: &App, source: Arc<dyn SessionLengthSource>) -> App {
    let state = (*app.state).clone().with_session_lengths(source);
    let state = Arc::new(state);
    App {
        router: build_identity_router(state.clone()),
        state,
        store: app.store.clone(),
        mailer: app.mailer.clone(),
        refreshed: app.refreshed.clone(),
    }
}

/// A server over `protocol` whose session lengths come from `source`.
fn app_with(
    protocol: HttpProtocol,
    source: Arc<dyn SessionLengthSource>,
) -> Result<App, Box<dyn std::error::Error>> {
    let app = App::with_config(AuthConfig::new(HOST, protocol, SECRET))?;
    Ok(with_source(&app, source))
}

/// A server over HTTP, as Node's probe was, holding sessions to `lengths`.
fn app(lengths: Option<SessionLengths>) -> Result<App, Box<dyn std::error::Error>> {
    app_with(HttpProtocol::Http, Arc::new(Lengths(lengths)))
}

fn rule(length: Option<i64>, idle: Option<i64>) -> SessionLengthRule {
    SessionLengthRule {
        length_in_minutes: length,
        idle_timeout_in_minutes: idle,
    }
}

/// Lengths for sign-ins that are not through SSO.
fn standard(rule: SessionLengthRule) -> Option<SessionLengths> {
    let sso = SessionLengthRule::default();
    Some(SessionLengths {
        standard: rule,
        sso,
    })
}

/// What express writes to take cookie `name` away at `/`.
fn removed(name: &str) -> String {
    format!("{name}=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT; SameSite=Lax")
}

/// What express writes to take the session's sign-out cookie away.
fn sign_out_removed() -> String {
    let expires = "Expires=Thu, 01 Jan 1970 00:00:00 GMT";
    format!("user-sign-out=; Path=/identity/logout; {expires}; HttpOnly; SameSite=Strict")
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    let values = headers.get_all(header::SET_COOKIE).iter();
    let values = values.filter_map(|value| value.to_str().ok());
    values.map(ToString::to_string).collect()
}

fn refused(message: &str) -> (StatusCode, Value) {
    (StatusCode::UNAUTHORIZED, json!({ "message": message }))
}

/// Ada's account, which signs in with `password()`.
async fn account(app: &App) -> TestResult {
    app.store.upsert_user(user(ADA, &password())?).await?;
    Ok(())
}

/// Signs Ada in: her refresh token, and her session's id.
async fn sign_in(app: &App) -> Result<(String, String), Box<dyn std::error::Error>> {
    let credentials = json!({ "data": { "email": ADA, "password": password() } });
    let (status, _, answer) = app.post("/api/identity/login", credentials).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let token = answer["_miscData"]["refreshToken"].as_str();
    let token = token.ok_or("no refresh token")?.to_string();
    let session = app.store.find_live_session_by_refresh_token(&token).await?;
    Ok((token, session.ok_or("no session")?.id))
}

/// Moves session `session_id` to have signed in and been last active so
/// many minutes ago, its refresh token expiring at `expires_at`.
fn age(app: &App, session_id: &str, signed_in: i64, last_active: i64, expires_at: DateTime<Utc>) {
    let now = Utc::now();
    let times = SessionTimes {
        signed_in_at: now - Duration::minutes(signed_in),
        last_active_at: now - Duration::minutes(last_active),
        refresh_token_expires_at: expires_at,
    };
    app.store.set_session_times(session_id, times);
}

/// Asks to renew, sending `cookies` and `body`.
async fn refresh(
    app: &App,
    cookies: Option<&str>,
    body: Value,
) -> Result<(StatusCode, Vec<String>, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/refresh-token")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::USER_AGENT, "Probe Browser");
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

/// The `Max-Age` of cookie `name` among `cookies`.
fn max_age(cookies: &[String], name: &str) -> Result<i64, Box<dyn std::error::Error>> {
    let prefix = format!("{name}=");
    let cookie = cookies.iter().find(|cookie| cookie.starts_with(&prefix));
    let cookie = cookie.ok_or("no such cookie")?;
    let max_age = cookie
        .split("; ")
        .find_map(|part| part.strip_prefix("Max-Age="));
    Ok(max_age.ok_or("no Max-Age")?.parse()?)
}

/// A refused refresh takes away every cookie the browser sent, as Node's
/// `removeAllCookies` does: each name once, in the order Node lists them,
/// at `/`, the session's sign-out cookie at its own path, and the refresh
/// token's always - again when it was sent. Before, it took none away.
async fn a_refused_refresh_takes_every_cookie_away_as_nodes_does() -> TestResult {
    let app = app(None)?;
    let jar = format!(
        "user-token=a; sso-{PAGE}=d; user-id=c; user-sign-out=f; user-refresh-token=b; user-id=dup"
    );
    let (status, cookies, answer) = refresh(&app, Some(&jar), json!({})).await?;
    assert_eq!((status, answer), refused(EXPIRED));
    let sso = format!("sso-{PAGE}");
    let node = [
        removed("user-token"),
        removed(&sso),
        removed("user-id"),
        sign_out_removed(),
        removed("user-refresh-token"),
        removed("user-refresh-token"),
    ];
    assert_eq!(cookies, node);

    let (status, cookies, answer) = refresh(&app, None, json!({})).await?;
    let signed_out = "You are signed out. Please sign in again.";
    assert_eq!((status, answer), refused(signed_out));
    assert_eq!(cookies, [removed("user-refresh-token")]);

    // Names that are array indexes first, from the smallest, as Node's
    // `for ... in` lists them.
    let numbered = "b=1; 10=x; 2=y; 007=z; a=2; 4294967295=m; 4294967294=n; +5=p; user-sign-out=s";
    let (_, cookies, _) = refresh(&app, Some(numbered), json!({})).await?;
    let node = [
        removed("2"),
        removed("10"),
        removed("4294967294"),
        removed("b"),
        removed("007"),
        removed("a"),
        removed("4294967295"),
        removed("+5"),
        sign_out_removed(),
        removed("user-refresh-token"),
    ];
    assert_eq!(cookies, node);

    // A name express cannot write is passed over. Node's throws on it, and
    // its refusal fails with a 500 that takes nothing away: not copied.
    let untokened = "we ird=1; ok=2; a,b=3; (x)=4";
    let (status, cookies, _) = refresh(&app, Some(untokened), json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(cookies, [removed("ok"), removed("user-refresh-token")]);
    Ok(())
}

/// A session that has lasted the server's length, or gone its idle timeout
/// without activity, is ended for that, where its person was last active,
/// and refused in Node's words - and so is its token asked again
/// (`getSessionLengthEndReason`). Before, the lengths were not kept.
async fn a_session_the_lengths_ended_is_refused_in_nodes_words() -> TestResult {
    let app = app(standard(rule(Some(60), Some(30))))?;
    account(&app).await?;
    let in_a_month = Utc::now() + Duration::days(29);

    let (token, session) = sign_in(&app).await?;
    age(&app, &session, 120, 1, in_a_month);
    let body = json!({ "refreshToken": token });
    let (status, cookies, answer) = refresh(&app, None, body.clone()).await?;
    assert_eq!((status, answer), refused(LASTED));
    assert_eq!(cookies, [removed("user-refresh-token")]);
    let reason = app.store.session_end_reason(&token).await?;
    assert_eq!(reason.as_deref(), Some("Session length reached"));
    let (status, _, answer) = refresh(&app, None, body).await?;
    assert_eq!((status, answer), refused(LASTED));

    let (token, session) = sign_in(&app).await?;
    age(&app, &session, 50, 40, in_a_month);
    let body = json!({ "refreshToken": token });
    let (status, _, answer) = refresh(&app, None, body.clone()).await?;
    assert_eq!((status, answer), refused(INACTIVE));
    let reason = app.store.session_end_reason(&token).await?;
    assert_eq!(reason.as_deref(), Some("Idle timeout reached"));
    let (status, _, answer) = refresh(&app, None, body).await?;
    assert_eq!((status, answer), refused(INACTIVE));
    Ok(())
}

/// A renewal keeps when its person was last active as the refresh reports
/// it, and the user agent that renewed it; its access token lives no
/// longer than the session may last. Without lengths, a report is not
/// asked for, and an access token lives its 15 minutes.
async fn a_renewal_keeps_the_reported_activity() -> TestResult {
    let app = app(standard(rule(Some(60), Some(30))))?;
    account(&app).await?;
    let (token, session) = sign_in(&app).await?;
    age(&app, &session, 50, 2, Utc::now() + Duration::days(29));
    let body = json!({
        "refreshToken": token,
        "inactiveForInSeconds": 60,
        "reportsActivityWhileInUse": true,
    });
    let reported = Utc::now() - Duration::seconds(60);
    let (status, cookies, answer) = refresh(&app, None, body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let renewed = answer["refreshToken"].as_str().ok_or("no refresh token")?;
    let session = app
        .store
        .find_live_session_by_refresh_token(renewed)
        .await?;
    let session = session.ok_or("not renewed")?;
    let off = (session.last_active_at - reported).num_seconds();
    assert!((0..5).contains(&off), "{off}");
    assert_eq!(session.user_agent.as_deref(), Some("Probe Browser"));
    // Ten minutes are left of its hour: its access token lives that long.
    let lives = max_age(&cookies, "user-token")?;
    assert!((595..=600).contains(&lives), "{lives}");

    let app = with_source(&app, Arc::new(Lengths(None)));
    let (token, _) = sign_in(&app).await?;
    let body = json!({ "refreshToken": token, "inactiveForInSeconds": 600 });
    let asked = Utc::now();
    let (status, cookies, answer) = refresh(&app, None, body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let renewed = answer["refreshToken"].as_str().ok_or("no refresh token")?;
    let session = app
        .store
        .find_live_session_by_refresh_token(renewed)
        .await?;
    let off = (session.ok_or("not renewed")?.last_active_at - asked).num_seconds();
    assert!((0..5).contains(&off), "{off}");
    assert_eq!(max_age(&cookies, "user-token")?, 900);
    Ok(())
}

/// A token sent twice - by two tabs at the same moment, or by a phone that
/// never got the first answer - is given the same session each time, by the
/// same new token. Before, the second was refused, and the refusal took away
/// the cookies the first had just been given. Once the new token has been
/// renewed itself, the old one is spent; and a sign-out with a token that
/// was replaced ends the session for the one that replaced it too.
async fn a_token_sent_twice_is_given_the_same_session() -> TestResult {
    let app = app(None)?;
    account(&app).await?;
    let (token, session) = sign_in(&app).await?;
    let body = json!({ "refreshToken": token });
    let (first, second) = tokio::join!(
        refresh(&app, None, body.clone()),
        refresh(&app, None, body.clone()),
    );
    let later = refresh(&app, None, body.clone()).await;
    let mut given = Vec::new();
    for answered in [first, second, later] {
        let (status, _, answer) = answered?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        given.push(answer["refreshToken"].clone());
    }
    let renewed = given.first().and_then(Value::as_str);
    let renewed = renewed.ok_or("no refresh token")?;
    assert_ne!(renewed, token);
    assert!(given.iter().all(|one| one == renewed), "{given:?}");
    let live = app
        .store
        .find_live_session_by_refresh_token(renewed)
        .await?;
    assert_eq!(live.ok_or("not renewed")?.id, session);

    let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": renewed })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let newest = answer["refreshToken"].as_str().ok_or("no refresh token")?;
    let (status, _, answer) = refresh(&app, None, body).await?;
    assert_eq!((status, answer), refused(EXPIRED));
    let live = app.store.find_live_session_by_refresh_token(newest).await?;
    assert_eq!(live.ok_or("ended by a spent token")?.id, session);

    let sign_out = json!({ "refreshToken": renewed });
    let (status, _, answer) = app.post("/api/identity/logout", sign_out).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    for ended in [renewed, newest] {
        let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": ended })).await?;
        assert_eq!((status, answer), refused(EXPIRED));
    }
    Ok(())
}

/// Each refusal ends the session it names, for Node's reason; a session
/// ended as it was renewed is refused for why it ended. Session lengths
/// that cannot be read renew nothing.
async fn refused_sessions_are_ended_for_nodes_reasons() -> TestResult {
    let app = app(None)?;
    account(&app).await?;

    let (token, session) = sign_in(&app).await?;
    age(&app, &session, 60, 30, Utc::now() - Duration::minutes(1));
    let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": token })).await?;
    assert_eq!((status, answer), refused(EXPIRED));
    let reason = app.store.session_end_reason(&token).await?;
    assert_eq!(reason.as_deref(), Some("Refresh token expired"));

    let unreadable = with_source(&app, Arc::new(Unreadable));
    let (token, _) = sign_in(&app).await?;
    let body = json!({ "refreshToken": token });
    let (status, _, _) = refresh(&unreadable, None, body.clone()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, answer) = refresh(&app, None, body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let mut ada = app.account(ADA).await?;
    ada.is_blocked = true;
    app.store.upsert_user(ada.clone()).await?;
    let renewed = answer["refreshToken"].as_str().ok_or("no refresh token")?;
    let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": renewed })).await?;
    let blocked = "Your account has been blocked. Please contact your administrator.";
    assert_eq!((status, answer), refused(blocked));
    let reason = app.store.session_end_reason(renewed).await?;
    assert_eq!(reason.as_deref(), Some("User blocked"));
    ada.is_blocked = false;
    app.store.upsert_user(ada).await?;

    // Ended by its idle timeout as it was renewed: refused for that.
    let (token, _) = sign_in(&app).await?;
    app.store
        .end_sessions_before_renewal("Idle timeout reached");
    let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": token })).await?;
    assert_eq!((status, answer), refused(INACTIVE));
    // Signed out as it was renewed: it has expired.
    app.store.end_sessions_before_renewal("User logout");
    let (token, _) = sign_in(&app).await?;
    let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": token })).await?;
    assert_eq!((status, answer), refused(EXPIRED));
    Ok(())
}

/// The refresh token a browser was given.
fn refresh_token(headers: &HeaderMap) -> Result<String, Box<dyn std::error::Error>> {
    let prefix = format!("{}=", cookie_names::USER_REFRESH_TOKEN);
    let cookies = set_cookies(headers);
    let cookie = cookies
        .iter()
        .find_map(|cookie| cookie.strip_prefix(&prefix));
    let token = cookie.and_then(|rest| rest.split(';').next());
    Ok(token.ok_or("no refresh token")?.to_string())
}

/// A project's own provider may not sign a master admin in, so a session it opened is ended
/// once its account is one, however that came about. A session of the server's own provider,
/// and one of the account's password, are renewed as a master admin's.
async fn a_projects_provider_keeps_no_master_admin_signed_in() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    account(&app).await?;
    let places = app.seed_saml_of_every_kind(&idp);
    let mut opened = Vec::new();
    for place in &places[..2] {
        let response = STANDARD.encode(idp.response(&place.sp, ADA)?);
        let form = [("SAMLResponse", response.as_str())];
        let (status, headers, _) = app.post_form(&place.acs, &form).await?;
        assert_eq!(status, StatusCode::FOUND, "{}", place.acs);
        opened.push(refresh_token(&headers)?);
    }
    let (with_password, _) = sign_in(&app).await?;
    opened.push(with_password);

    let renewals = opened.iter().zip([false, true, true]);
    let mut renewed = Vec::new();
    for (token, _) in renewals.clone() {
        let (status, _, answer) = refresh(&app, None, json!({ "refreshToken": token })).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let token = answer["refreshToken"].as_str().ok_or("no refresh token")?;
        renewed.push(token.to_string());
    }

    let mut ada = app.account(ADA).await?;
    ada.is_master_admin = true;
    app.store.upsert_user(ada).await?;
    for (token, (_, stays)) in renewed.iter().zip(renewals) {
        let (status, cookies, answer) =
            refresh(&app, None, json!({ "refreshToken": token })).await?;
        if stays {
            assert_eq!(status, StatusCode::OK, "{answer}");
            let access_token = answer["accessToken"].as_str().ok_or("no access token")?;
            let claims = JsonWebToken::decode_json_payload(
                &app.state.config.token_signing_key,
                access_token,
                DecodeOptions::default(),
            )?;
            assert_eq!(claims["isMasterAdmin"], true);
            continue;
        }
        // It tells whoever runs the provider nothing of what the account became.
        assert_eq!((status, answer), refused(EXPIRED));
        assert!(cookies
            .iter()
            .all(|cookie| cookie.contains("Expires=Thu, 01 Jan 1970")));
        let reason = app.store.session_end_reason(token).await?;
        assert_eq!(reason.as_deref(), Some("Made a master admin"));
    }
    Ok(())
}

/// An SSO sign-in's token, and its cookie, live as long as the server lets
/// a session signed in through SSO last. Before, always 30 days.
async fn an_sso_sign_in_lives_no_longer_than_the_sso_length() -> TestResult {
    let sso_hour = SessionLengths {
        standard: SessionLengthRule::default(),
        sso: rule(Some(60), None),
    };
    let app = app_with(HttpProtocol::Https, Arc::new(Lengths(Some(sso_hour))))?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 5);
    let (status, headers, _) = app.saml_sign_in(&idp, ADA).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(
        max_age(&set_cookies(&headers), &format!("sso-{PROJECT}"))?,
        3600
    );
    Ok(())
}

/// Sign-in reads session lengths BEFORE creating a `UserSession` (failing closed with zero
/// persisted sessions when lengths cannot be read) and caps the issued access token JWT and
/// cookie TTL to the configured Enterprise session length (#16532).
async fn sign_in_checks_session_lengths_before_creating_session_and_caps_access_token_ttl(
) -> TestResult {
    // 1. Unreadable session lengths fail closed BEFORE creating any session (password + SAML SSO).
    let base = app_with(HttpProtocol::Https, Arc::new(Unreadable))?;
    account(&base).await?;
    let ada = base.account(ADA).await?;
    let (status, _, _) = base
        .post(
            "/api/identity/login",
            json!({ "data": { "email": ADA, "password": password() } }),
        )
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        base.store.list_user_sessions(&ada.id).await?.is_empty(),
        "password sign-in must not insert a UserSession when session lengths cannot be read"
    );

    let idp = Idp::new()?;
    base.seed_project_saml(&idp, 5);
    let (status, _, _) = base.saml_sign_in(&idp, ADA).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(
        base.store.list_user_sessions(&ada.id).await?.is_empty(),
        "SAML SSO sign-in must not insert a UserSession when session lengths cannot be read"
    );

    // 2. Enterprise session lengths apply at sign-in for both password and SAML SSO sessions,
    //    computing access token JWT & cookie TTL via `access_token_lifetime_in_seconds` and
    //    reusing the single pre-creation `session_lengths()` read for the SSO cookie TTL.
    let min_lengths = SessionLengths {
        standard: rule(Some(15), None),
        sso: rule(Some(20), None),
    };
    let capped = with_source(&base, Arc::new(Lengths(Some(min_lengths))));
    let (status, headers, answer) = capped
        .post(
            "/api/identity/login",
            json!({ "data": { "email": ADA, "password": password() } }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let cookies = set_cookies(&headers);
    let cookie_ttl = max_age(&cookies, cookie_names::USER_TOKEN)?;
    assert!(
        (1..=900).contains(&cookie_ttl),
        "expected access token cookie Max-Age within 1..=900s, got {cookie_ttl}"
    );
    let access_jwt = cookies
        .iter()
        .find_map(|c| {
            c.strip_prefix(&format!("{}=", cookie_names::USER_TOKEN))
                .and_then(|rest| rest.split(';').next())
        })
        .ok_or("missing user-token cookie")?;
    let payload = JsonWebToken::decode_json_payload(
        &capped.state.config.token_signing_key,
        access_jwt,
        DecodeOptions::default(),
    )?;
    let exp = payload["exp"].as_i64().ok_or("missing exp")?;
    let iat = payload["iat"].as_i64().ok_or("missing iat")?;
    assert_eq!(
        exp - iat,
        cookie_ttl,
        "access JWT lifetime must match capped user-token cookie Max-Age"
    );

    // 3. SAML SSO sign-in uses the SSO session length rule (20 min = 1200s) for the SSO cookie
    //    without issuing a second post-insert `session_lengths()` query.
    let (status, headers, _) = capped.saml_sign_in(&idp, ADA).await?;
    assert_eq!(status, StatusCode::FOUND);
    let sso_cookies = set_cookies(&headers);
    let sso_access_ttl = max_age(&sso_cookies, cookie_names::USER_TOKEN)?;
    assert!(
        (1..=900).contains(&sso_access_ttl),
        "expected SSO access token cookie Max-Age within 1..=900s, got {sso_access_ttl}"
    );
    assert_eq!(max_age(&sso_cookies, &format!("sso-{PROJECT}"))?, 1200);
    Ok(())
}

ou_auth::twin_tests!(
    a_refused_refresh_takes_every_cookie_away_as_nodes_does,
    a_session_the_lengths_ended_is_refused_in_nodes_words,
    a_renewal_keeps_the_reported_activity,
    a_token_sent_twice_is_given_the_same_session,
    refused_sessions_are_ended_for_nodes_reasons,
    a_projects_provider_keeps_no_master_admin_signed_in,
    an_sso_sign_in_lives_no_longer_than_the_sso_length,
    sign_in_checks_session_lengths_before_creating_session_and_caps_access_token_ttl,
);
