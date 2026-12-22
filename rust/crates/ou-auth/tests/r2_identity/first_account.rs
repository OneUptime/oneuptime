//! A self-hosted server's first account, which becomes its admin, as Node
//! makes it (#12837, #14011): through `/signup`, with the server's setup
//! token in `miscDataProps.setupToken`, even while sign-up is turned off;
//! `/first-account` only says whether the server awaits it.

use crate::common::{App, Logs, TestResult, PROJECT};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use ou_auth::first_admin::{SETUP_TOKEN_MISSING_MESSAGE, SETUP_TOKEN_WRONG_MESSAGE};
use ou_auth::router::GlobalAuthSettings;
use serde_json::{json, Value};

const SIGN_UP_TURNED_OFF: &str = "Sign up is turned off on this OneUptime server. If you were invited, use the link in your invitation email. Otherwise, ask your server's admin to turn it on.";

/// The server's setup token here, made at run time.
pub fn setup_token() -> String {
    ["set", "up", "this", "server"].join("-")
}

fn password() -> String {
    ["First", "Admin", "Password", "3"].join("-")
}

/// The registration form for `email`, carrying `misc` as `miscDataProps`.
pub fn sign_up(email: &str, misc: Value) -> Value {
    json!({
        "data": { "name": "Ada Lovelace", "email": email, "password": password() },
        "miscDataProps": misc,
    })
}

/// What `/first-account` answers, and whether it may be kept.
async fn first_account(
    app: &App,
) -> Result<(StatusCode, Value, String), Box<dyn std::error::Error>> {
    // The Accounts page posts no body.
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/first-account")
        .body(Body::empty())?;
    let (status, headers, bytes) = app.send(request).await?;
    let cache = headers
        .get(header::CACHE_CONTROL)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    Ok((status, serde_json::from_slice(&bytes)?, cache))
}

fn awaiting(is_awaiting: bool) -> Value {
    json!({ "isAwaitingFirstAccount": is_awaiting })
}

fn message(text: &str) -> Value {
    json!({ "message": text })
}

/// With the server's setup token set, the first account signs up with it
/// alone, and becomes the server's admin, its address taken as verified;
/// without it, or with another, nothing is made. `/first-account` makes no
/// account: it says the server awaits one, and then that it no longer does.
/// Before, `/signup` refused the first account and `/first-account` made it.
async fn the_first_account_signs_up_with_the_setup_token() -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some(setup_token()),
        ..GlobalAuthSettings::default()
    });
    let answer = first_account(&app).await?;
    assert_eq!(
        answer,
        (StatusCode::OK, awaiting(true), "no-store".to_string())
    );

    let ada = "ada@example.com";
    for (misc, refusal) in [
        (json!({}), SETUP_TOKEN_MISSING_MESSAGE),
        (json!({ "setupToken": "   " }), SETUP_TOKEN_MISSING_MESSAGE),
        (
            json!({ "setupToken": "not-the-token" }),
            SETUP_TOKEN_WRONG_MESSAGE,
        ),
    ] {
        let (status, _, answer) = app.post("/api/identity/signup", sign_up(ada, misc)).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, message(refusal))
        );
    }
    assert_eq!(first_account(&app).await?.1, awaiting(true));

    let token = format!(" {} ", setup_token());
    let misc = json!({ "setupToken": token });
    let (status, _, answer) = app.post("/api/identity/signup", sign_up(ada, misc)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["isMasterAdmin"], true);
    let admin = app.account(ada).await?;
    assert!(admin.is_master_admin && admin.is_email_verified);
    assert_eq!(first_account(&app).await?.1, awaiting(false));

    // The next account is no admin, and needs no token.
    let grace = "grace@example.com";
    let (status, _, answer) = app
        .post("/api/identity/signup", sign_up(grace, json!({})))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!app.account(grace).await?.is_master_admin);
    Ok(())
}

/// While sign-up is turned off, the setup token still makes the first
/// account (`isFirstAdminSignUp`), and nothing else signs up: not without
/// it, and not once the first account exists.
async fn sign_up_turned_off_still_takes_the_first_account() -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        first_account_setup_token: Some(setup_token()),
        ..GlobalAuthSettings::default()
    });
    let turned_off = (StatusCode::BAD_REQUEST, message(SIGN_UP_TURNED_OFF));
    let ada = "ada@example.com";
    for misc in [json!({}), json!({ "setupToken": "not-the-token" })] {
        let (status, _, answer) = app.post("/api/identity/signup", sign_up(ada, misc)).await?;
        assert_eq!((status, answer), turned_off);
    }

    let misc = json!({ "setupToken": setup_token() });
    let (status, _, answer) = app.post("/api/identity/signup", sign_up(ada, misc)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app.account(ada).await?.is_master_admin);

    let misc = json!({ "setupToken": setup_token() });
    let grace = sign_up("grace@example.com", misc);
    let (status, _, answer) = app.post("/api/identity/signup", grace).await?;
    assert_eq!((status, answer), turned_off);
    Ok(())
}

/// A server with a project but no account - its accounts emptied out from
/// under it - is not a new one: it awaits no first account, and the next
/// sign-up is no admin (`isInstanceAwaitingFirstUser`).
async fn a_server_with_a_project_awaits_no_first_account() -> TestResult {
    let app = App::new()?;
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some(setup_token()),
        ..GlobalAuthSettings::default()
    });
    app.store.seed_project(PROJECT, vec![], None);
    assert_eq!(first_account(&app).await?.1, awaiting(false));
    let ada = "ada@example.com";
    let (status, _, answer) = app
        .post("/api/identity/signup", sign_up(ada, json!({})))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(!app.account(ada).await?.is_master_admin);
    Ok(())
}

/// A server given no setup token asks the first account for none.
async fn without_a_setup_token_the_first_account_needs_none() -> TestResult {
    let app = App::new()?;
    let ada = "ada@example.com";
    let (status, _, answer) = app
        .post("/api/identity/signup", sign_up(ada, json!({})))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert!(app.account(ada).await?.is_master_admin);
    Ok(())
}

/// OneUptime's cloud never awaits a first account, and makes no sign-up its
/// admin (`createUserOnSignup` with billing on). Before, its first sign-up
/// became a master admin.
async fn the_cloud_has_no_first_account() -> TestResult {
    let app = App::cloud()?;
    assert_eq!(first_account(&app).await?.1, awaiting(false));
    let ada = "ada@example.com";
    let (status, _, _) = app
        .post("/api/identity/signup", sign_up(ada, json!({})))
        .await?;
    assert_eq!(status, StatusCode::OK);
    app.outbox().await?;
    assert!(!app.account(ada).await?.is_master_admin);
    Ok(())
}

/// When the accounts cannot be counted, `/first-account` says the server
/// awaits none, and the usual sign-in page shows, the failure logged; a
/// sign-up is refused.
async fn an_uncountable_server_awaits_no_first_account() -> TestResult {
    let app = App::new()?;
    app.store.simulate_account_store_outage(true);
    let (logs, recording) = Logs::record();
    assert_eq!(first_account(&app).await?.1, awaiting(false));
    drop(recording);
    let logged = logs.text();
    assert!(
        logged.contains("Could not tell whether this server has an account yet")
            && logged.contains("The accounts could not be counted."),
        "{logged}"
    );
    let ada = "ada@example.com";
    let (status, _, _) = app
        .post("/api/identity/signup", sign_up(ada, json!({})))
        .await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

ou_auth::twin_tests!(
    the_first_account_signs_up_with_the_setup_token,
    sign_up_turned_off_still_takes_the_first_account,
    a_server_with_a_project_awaits_no_first_account,
    without_a_setup_token_the_first_account_needs_none,
    the_cloud_has_no_first_account,
    an_uncountable_server_awaits_no_first_account,
);
