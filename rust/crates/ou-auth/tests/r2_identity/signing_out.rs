//! Signing out ends the session, whichever of its credentials the request
//! still holds, leaves the browser none of its cookies, and says so only when
//! it did (Node's `/logout`).

use crate::common::{user, App, TestResult, PROJECT};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use ou_auth::crypto_tokens::cookie_names;
use ou_auth::router::IdentityStore;
use serde_json::{json, Value};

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

ou_auth::twin_tests!(
    a_sign_out_ends_the_session_by_any_credential_it_still_holds,
    a_session_that_could_not_be_ended_is_not_said_to_be,
    a_sign_out_passes_over_cookie_names_it_could_never_have_set,
);
