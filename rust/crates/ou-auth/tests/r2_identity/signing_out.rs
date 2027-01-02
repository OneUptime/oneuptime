//! Signing out ends the session, whichever of its credentials the request
//! still holds, leaves the browser none of its cookies, and says so only when
//! it did (Node's `/logout`).

use crate::common::{user, App, TestResult, PROJECT};
use crate::private_sessions::{server, visited, AT_HOME, AT_WORK};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use ou_auth::crypto_tokens::cookie_names;
use ou_auth::router::IdentityStore;
use ou_auth::testing::TwinResult;
use ou_db_pg::session_audit::SessionAuditAction::{SignIn, SignOut};
use ou_db_pg::RecordingAuditEmitter;
use serde_json::{json, Value};
use std::sync::Arc;

const ADA: &str = "ada@example.com";

fn password() -> String {
    ["Correct", "Horse", "Battery", "1"].join("-")
}

/// What a sign-in left its client with.
struct SignedIn {
    access_token: String,
    refresh_token: String,
    sign_out_cookie: String,
}

async fn sign_in(app: &App) -> Result<SignedIn, Box<dyn std::error::Error>> {
    let body = json!({ "data": { "email": ADA, "password": password() } });
    let (status, headers, answer) = app.post("/api/identity/login", body).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let token = |name: &str| {
        let token = answer["_miscData"][name].as_str();
        token.map(str::to_string).ok_or("no token")
    };
    let prefix = format!("{}=", cookie_names::USER_SIGN_OUT);
    let cookies = set_cookies(&headers);
    let sign_out_cookie = cookies
        .iter()
        .find_map(|cookie| cookie.split(';').next()?.strip_prefix(&prefix))
        .ok_or("no sign-out cookie")?;
    Ok(SignedIn {
        access_token: token("accessToken")?,
        refresh_token: token("refreshToken")?,
        sign_out_cookie: sign_out_cookie.to_string(),
    })
}

fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    let values = headers.get_all(header::SET_COOKIE).iter();
    let values = values.filter_map(|value| value.to_str().ok());
    values.map(ToString::to_string).collect()
}

/// The names of the cookies an answer takes away.
fn removed(headers: &HeaderMap) -> Vec<String> {
    set_cookies(headers)
        .iter()
        .filter(|cookie| cookie.contains("Expires=Thu, 01 Jan 1970"))
        .filter_map(|cookie| Some(cookie.split_once('=')?.0.to_string()))
        .collect()
}

async fn sign_out(
    app: &App,
    cookies: &[(&str, &str)],
    body: &Value,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/logout")
        .header(header::CONTENT_TYPE, "application/json");
    if !cookies.is_empty() {
        let sent: Vec<String> = cookies.iter().map(|(n, v)| format!("{n}={v}")).collect();
        request = request.header(header::COOKIE, sent.join("; "));
    }
    let body = match body {
        Value::Null => Body::empty(),
        body => Body::from(serde_json::to_vec(body)?),
    };
    let (status, headers, bytes) = app.send(request.body(body)?).await?;
    Ok((status, headers, serde_json::from_slice(&bytes)?))
}

async fn a_sign_out_ends_the_session_by_any_credential_it_still_holds() -> TestResult {
    let app = App::new()?;
    let ada = app.store.upsert_user(user(ADA, &password())?).await?;
    let sso = cookie_names::project_sso_cookie(PROJECT);
    for credential in ["phone", "refresh", "access", "renewed", "sign-out"] {
        let held = sign_in(&app).await?;
        assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 1);
        let refresh = (
            cookie_names::USER_REFRESH_TOKEN,
            held.refresh_token.as_str(),
        );
        let access = (cookie_names::USER_TOKEN, held.access_token.as_str());
        let sign_out_cookie = (cookie_names::USER_SIGN_OUT, held.sign_out_cookie.as_str());
        // A renewal whose answer never came back left the refresh token stale.
        let stale = (cookie_names::USER_REFRESH_TOKEN, "a-token-replaced-since");
        let mut cookies = match credential {
            "phone" => vec![],
            "refresh" => vec![refresh],
            "access" => vec![access],
            "renewed" => vec![stale, access],
            _ => vec![stale, sign_out_cookie],
        };
        let body = match credential {
            "phone" => json!({ "refreshToken": held.refresh_token }),
            _ => Value::Null,
        };
        cookies.push((sso.as_str(), "the-first-persons"));
        let (status, headers, answer) = sign_out(&app, &cookies, &body).await?;
        assert_eq!(status, StatusCode::OK, "{credential} {answer}");
        let sessions = app.store.list_user_sessions(&ada.id).await?;
        assert!(sessions.is_empty(), "{credential}");
        // Nobody finds a cookie of hers in that browser.
        let removed = removed(&headers);
        for (name, _) in cookies {
            assert!(removed.iter().any(|r| r == name), "{credential} {name}");
        }
    }
    Ok(())
}

async fn a_session_that_could_not_be_ended_is_not_said_to_be() -> TestResult {
    let app = App::new()?;
    let ada = app.store.upsert_user(user(ADA, &password())?).await?;
    let held = sign_in(&app).await?;
    app.store.simulate_session_revocation_outage(true);
    let cookies = [
        (
            cookie_names::USER_REFRESH_TOKEN,
            held.refresh_token.as_str(),
        ),
        (cookie_names::USER_TOKEN, held.access_token.as_str()),
    ];
    let (status, headers, answer) = sign_out(&app, &cookies, &Value::Null).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{answer}");
    assert_eq!(answer.get("loggedOut"), None, "{answer}");
    // The browser is left without them all the same.
    let removed = removed(&headers);
    assert!(cookies
        .iter()
        .all(|(name, _)| removed.iter().any(|r| r == name)));
    app.store.simulate_session_revocation_outage(false);
    assert_eq!(app.store.list_user_sessions(&ada.id).await?.len(), 1);

    let (status, _, _) = sign_out(&app, &cookies, &Value::Null).await?;
    assert_eq!(status, StatusCode::OK);
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    Ok(())
}

/// Cookies whose names the server could never have set - as another app on the same domain
/// may set them: `a:b`, `a@b`, `foo[bar]`, a name with a space - are passed over, and the
/// sign-out still ends the session and takes its cookies away (#14077: Node's failed with a 500
/// "argument name is invalid" and left them set).
async fn a_sign_out_passes_over_cookie_names_it_could_never_have_set() -> TestResult {
    let app = App::new()?;
    let ada = app.store.upsert_user(user(ADA, &password())?).await?;
    let held = sign_in(&app).await?;
    let others = ["a:b", "a@b", "foo[bar]", "a b"];
    let mut cookies: Vec<(&str, &str)> = others.iter().map(|name| (*name, "1")).collect();
    cookies.push((
        cookie_names::USER_REFRESH_TOKEN,
        held.refresh_token.as_str(),
    ));
    cookies.push((cookie_names::USER_TOKEN, held.access_token.as_str()));
    let (status, headers, answer) = sign_out(&app, &cookies, &Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app.store.list_user_sessions(&ada.id).await?.is_empty());
    let removed = removed(&headers);
    for name in [cookie_names::USER_REFRESH_TOKEN, cookie_names::USER_TOKEN] {
        assert!(removed.iter().any(|r| r == name), "{name}: {removed:?}");
    }
    for name in others {
        assert!(!removed.iter().any(|r| r == name), "{name}: {removed:?}");
    }
    Ok(())
}

/// Another app on the same domain may have set cookies of its own, in any language, and a browser
/// may send its cookies in several lines: OneUptime still reads the ones it set. The session is
/// renewed, and signing out ends it and takes its cookies away.
async fn a_session_is_read_beside_another_apps_cookies_and_from_any_line() -> TestResult {
    let app = App::new()?;
    let ada = app.store.upsert_user(user(ADA, &password())?).await?;
    let own = cookie_names::USER_REFRESH_TOKEN;
    for (others, lines) in [
        ("greeting=Gr\u{fc}\u{df}e", 1),
        ("gr\u{fc}\u{df}e=hello", 1),
        ("greeting=Gr\u{fc}\u{df}e", 2),
        ("theme=dark", 2),
    ] {
        let held = sign_in(&app).await?;
        let cookies = [others.to_string(), format!("{own}={}", held.refresh_token)];
        let cookies = if lines == 1 {
            vec![cookies.join("; ")]
        } else {
            cookies.to_vec()
        };
        let asked = |route: &str| {
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!("/api/identity/{route}"));
            let request = cookies.iter().fold(request, |request, line| {
                request.header(header::COOKIE, line.as_bytes())
            });
            request.body(Body::empty())
        };
        let (status, _, _) = app.send(asked("refresh-token")?).await?;
        assert_eq!(status, StatusCode::OK, "{others} in {lines}");
        let (status, headers, _) = app.send(asked("logout")?).await?;
        assert_eq!(status, StatusCode::OK, "{others} in {lines}");
        let removed = removed(&headers);
        let is_removed = removed.iter().any(|name| name == own);
        assert!(is_removed, "{others} in {lines}: {removed:?}");
        let left = app.store.list_user_sessions(&ada.id).await?;
        assert!(left.is_empty(), "{others} in {lines}");
    }
    Ok(())
}

/// Signing out, signing one other session out and signing all others out each go into the audit
/// log with the address they were asked from, wherever the session was used last.
async fn the_audit_log_says_from_where_a_person_signed_out() -> TestResult {
    let recorder = Arc::new(RecordingAuditEmitter::default());
    let app = server(&recorder)?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    let (at_home, at_work) = (visited(&app, AT_HOME), visited(&app, AT_WORK));
    let (home, work) = (Some("203.0.113.7"), Some("198.51.100.9"));

    let held = sign_in(&at_home).await?;
    let refresh = (
        cookie_names::USER_REFRESH_TOKEN,
        held.refresh_token.as_str(),
    );
    let (status, _, answer) = sign_out(&at_work, &[refresh], &Value::Null).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");

    let kept = sign_in(&at_home).await?;
    for signs_out_all_others in [false, true] {
        sign_in(&at_home).await?;
        let other = recorder.session_events().pop().ok_or("no sign-in")?;
        let (sessions, revoked) = if signs_out_all_others {
            ("revoke-others".to_string(), json!({ "revokedCount": 1 }))
        } else {
            (
                format!("{}/revoke", other.session_id),
                json!({ "revoked": true, "isCurrentSession": false }),
            )
        };
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/identity/sessions/{sessions}"))
            .header(
                header::AUTHORIZATION,
                format!("Bearer {}", kept.access_token),
            )
            .body(Body::empty())?;
        let (status, _, answer) = at_work.send(request).await?;
        assert_eq!(status, StatusCode::OK, "{sessions}");
        assert_eq!(serde_json::from_slice::<Value>(&answer)?, revoked);
    }

    let events = recorder.session_events();
    let told: Vec<_> = events
        .iter()
        .map(|event| (event.action, event.ip_address.as_deref()))
        .collect();
    assert_eq!(
        told,
        [
            (SignIn, home),
            (SignOut, work),
            (SignIn, home),
            (SignIn, home),
            (SignOut, work),
            (SignIn, home),
            (SignOut, work),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_persons_sign_outs_are_in_the_audit_log_with_their_address() -> TwinResult {
    ou_auth::testing::postgres(the_audit_log_says_from_where_a_person_signed_out()).await
}

ou_auth::twin_tests!(
    a_sign_out_ends_the_session_by_any_credential_it_still_holds,
    a_session_that_could_not_be_ended_is_not_said_to_be,
    a_sign_out_passes_over_cookie_names_it_could_never_have_set,
    a_session_is_read_beside_another_apps_cookies_and_from_any_line,
);
