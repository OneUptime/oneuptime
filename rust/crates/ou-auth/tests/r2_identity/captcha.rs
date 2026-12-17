//! The captcha a server with `CAPTCHA_ENABLED` asks for before a sign-up, a password sign-in,
//! and the sign-in links it emails to an address the request names.

use crate::common::{user, App, TestResult};
use axum::http::{HeaderMap, StatusCode};
use axum::{routing::post, Form, Json, Router};
use ou_auth::router::IdentityStore as _;
use ou_security::CaptchaVerifier;
use serde_json::{json, Value};
use std::collections::HashMap;
use tokio::net::TcpListener;

const ADA: &str = "ada@example.com";
const SECRET_KEY: &str = "captcha-secret";
const MISSING: &str = "Captcha token is missing. Please complete the verification challenge.";
const FAILED: &str = "Captcha verification failed. Please try again.";

/// hCaptcha's `siteverify` for the tests: `solved` is the one good token.
async fn captcha_service() -> Result<String, Box<dyn std::error::Error>> {
    let check = |Form(asked): Form<HashMap<String, String>>| async move {
        let is_solved = asked.get("secret").is_some_and(|secret| secret == SECRET_KEY)
            && asked.get("response").is_some_and(|token| token == "solved");
        Json(json!({ "success": is_solved }))
    };
    let service = Router::new().route("/siteverify", post(check));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, service).await;
    });
    Ok(format!("http://{address}/siteverify"))
}

fn password() -> String {
    ["Captcha", "Asked", "For", "7"].join("-")
}

/// Posts `data` to `route` with `misc` as its `miscDataProps`.
async fn ask(
    app: &App,
    route: &str,
    data: &Value,
    misc: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let path = format!("/api/identity/{route}");
    let body = json!({ "data": data, "miscDataProps": misc });
    let (status, _, answer): (_, HeaderMap, _) = app.post(&path, body).await?;
    Ok((status, answer))
}

#[tokio::test]
async fn the_sign_in_pages_captcha_is_checked_before_anything_is_done() -> TestResult {
    let captcha = CaptchaVerifier::new(true, Some(SECRET_KEY.to_string()))
        .with_verify_url(captcha_service().await?);
    let app = App::with_captcha(captcha)?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    let sign_in = json!({ "email": ADA, "password": password() });
    let address = json!({ "email": ADA });
    let bea = json!({ "email": "bea@example.com", "password": password(), "name": "Bea" });
    let routes = [
        ("login", &sign_in),
        ("send-magic-link", &address),
        ("send-sso-sign-in-links", &address),
        ("signup", &bea),
    ];
    for (route, data) in routes {
        for (misc, refusal) in [
            (json!({}), MISSING),
            (json!({ "captchaToken": " " }), MISSING),
            (json!({ "captchaToken": "guessed" }), FAILED),
        ] {
            let (status, answer) = ask(&app, route, data, misc.clone()).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{route} {misc}");
            assert_eq!(answer, json!({ "error": refusal }), "{route} {misc}");
        }
    }
    // Nobody was mailed, and nobody has an account they did not have.
    assert!(app.outbox().await?.is_empty());
    assert!(app.account("bea@example.com").await.is_err());

    let solved = json!({ "captchaToken": "solved" });
    for (route, data) in routes {
        let (status, answer) = ask(&app, route, data, solved.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{route} {answer}");
    }
    assert!(app.account("bea@example.com").await.is_ok());
    Ok(())
}

/// A server told to ask for a captcha without hCaptcha's key lets nobody past it; one that asks
/// for none signs in without.
#[tokio::test]
async fn a_captcha_that_cannot_be_checked_is_not_waved_through() -> TestResult {
    let sign_in = json!({ "email": ADA, "password": password() });
    let solved = json!({ "captchaToken": "solved" });
    let app = App::with_captcha(CaptchaVerifier::new(true, None))?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    let (status, answer) = ask(&app, "login", &sign_in, solved).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(answer, json!({ "error": FAILED }));

    let app = App::new()?;
    app.store.upsert_user(user(ADA, &password())?).await?;
    let (status, _) = ask(&app, "login", &sign_in, json!({})).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}
