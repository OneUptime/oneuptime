//! The captcha of the routes Node asks one of (`CaptchaUtil.verifyCaptcha`):
//! signing up, the first step of signing in with a password, and asking for
//! a sign-in link or for SSO sign-in links. While the server turns captcha
//! on (`CAPTCHA_ENABLED`), each takes its token from
//! `miscDataProps.captchaToken`, or else from `captchaToken`, and refuses a
//! request without one hCaptcha passes, in `error` as Node throws it, before
//! anything else is done for it.
//!
//! Without it a script signs up, and asks for sign-in links, as fast as it
//! likes: in December 2026 one person signed up to OneUptime Cloud again
//! and again from a script, with disposable inboxes, and used the trial
//! project each account made for abuse.

use crate::common::{user, App, TestResult, HOST, SECRET};
use axum::http::StatusCode;
use axum::routing::post;
use axum::Router;
use ou_auth::account_mail::AccountMailKind;
use ou_auth::router::IdentityStore;
use ou_auth::server_sending::ServerEmailConfig;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_security::CaptchaVerifier;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const MISSING: &str = "Captcha token is missing. Please complete the verification challenge.";
const FAILED: &str = "Captcha verification failed. Please try again.";
/// The server's hCaptcha secret, and the one token hCaptcha passes for it.
const CAPTCHA_SECRET: &str = "hcaptcha-secret";
const GOOD: &str = "a-solved-challenge";

/// hCaptcha's siteverify, as far as these routes use it: it passes `GOOD`
/// sent with the server's secret and nothing else, and keeps what it was
/// sent.
struct FakeHCaptcha {
    url: String,
    asked: Arc<Mutex<Vec<String>>>,
    server: JoinHandle<()>,
}

impl FakeHCaptcha {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        let asked: Arc<Mutex<Vec<String>>> = Arc::default();
        let kept = asked.clone();
        let siteverify = Router::new().route(
            "/siteverify",
            post(move |body: String| async move {
                let passes = body.contains(&format!("secret={CAPTCHA_SECRET}"))
                    && body.contains(&format!("response={GOOD}"));
                kept.lock().push(body);
                format!("{{\"success\":{passes}}}")
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/siteverify", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, siteverify).await;
        });
        Ok(Self { url, asked, server })
    }

    /// The server's check, turned on and asking this stand-in. Its time
    /// limit is generous: on a busy machine each check builds its HTTP
    /// client, trust store and all, which a few seconds may not cover.
    fn verifier(&self) -> CaptchaVerifier {
        CaptchaVerifier::new(true, Some(CAPTCHA_SECRET.to_string()))
            .with_verify_url(self.url.clone())
            .with_timeout(Duration::from_secs(60))
    }

    fn times_asked(&self) -> usize {
        self.asked.lock().len()
    }
}

impl Drop for FakeHCaptcha {
    fn drop(&mut self) {
        self.server.abort();
    }
}

/// OneUptime's cloud, checking captchas with `hcaptcha`.
fn cloud(hcaptcha: &FakeHCaptcha) -> Result<App, Box<dyn std::error::Error>> {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.is_billing_enabled = true;
    App::with_captcha(config, hcaptcha.verifier())
}

fn password() -> String {
    ["Captcha", "Password", "7"].join("-")
}

fn sign_up(email: &str, misc: Value) -> Value {
    json!({
        "data": {
            "name": "Ada Lovelace",
            "email": email,
            "password": { "_type": "HashedString", "value": password() },
        },
        "miscDataProps": misc,
    })
}

fn refused(text: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": text }))
}

async fn answer(
    app: &App,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, _, value) = app.post(uri, body).await?;
    Ok((status, value))
}

/// A sign-up without a token hCaptcha passes makes no account and sends
/// nothing; one with it signs up as before, the token taken from
/// `miscDataProps` or from the body.
async fn signing_up_asks_for_the_captcha() -> TestResult {
    let hcaptcha = FakeHCaptcha::start().await?;
    let app = cloud(&hcaptcha)?;
    let uri = "/api/identity/signup";

    let no_token = answer(&app, uri, sign_up("ada@example.com", json!({}))).await?;
    assert_eq!(no_token, refused(MISSING));
    let blank = sign_up("ada@example.com", json!({ "captchaToken": "  " }));
    assert_eq!(answer(&app, uri, blank).await?, refused(MISSING));
    assert_eq!(hcaptcha.times_asked(), 0, "nothing to ask hCaptcha of");

    let wrong = sign_up("ada@example.com", json!({ "captchaToken": "made-up" }));
    assert_eq!(answer(&app, uri, wrong).await?, refused(FAILED));
    assert_eq!(hcaptcha.times_asked(), 1);
    assert!(app
        .store
        .find_user_by_email("ada@example.com")
        .await?
        .is_none());
    assert!(app.outbox().await?.is_empty());

    let solved = sign_up("ada@example.com", json!({ "captchaToken": GOOD }));
    let (status, body) = answer(&app, uri, solved).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["_miscData"]["emailVerificationRequired"], json!(true));

    // The token where an older page puts it: beside the form, not in it.
    let mut beside = sign_up("grace@example.com", json!({}));
    beside["captchaToken"] = json!(GOOD);
    let (status, body) = answer(&app, uri, beside).await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // Each answer's email is sent after it, in no set order.
    let mut sent: Vec<String> = app.outbox().await?.into_iter().map(|m| m.to).collect();
    sent.sort();
    assert_eq!(sent, ["ada@example.com", "grace@example.com"]);
    Ok(())
}

/// The first step of a password sign-in asks for the captcha before the
/// password is looked at; the right password with a solved captcha signs
/// in as before.
async fn the_first_step_of_a_password_sign_in_asks_for_the_captcha() -> TestResult {
    let hcaptcha = FakeHCaptcha::start().await?;
    let app = cloud(&hcaptcha)?;
    app.store
        .upsert_user(user("ada@example.com", &password())?)
        .await?;
    let uri = "/api/identity/login";
    let credentials = |misc: Value| {
        json!({
            "data": { "email": "ada@example.com", "password": password() },
            "miscDataProps": misc,
        })
    };

    let no_token = answer(&app, uri, credentials(json!({}))).await?;
    assert_eq!(no_token, refused(MISSING));
    let wrong = answer(&app, uri, credentials(json!({ "captchaToken": "made-up" }))).await?;
    assert_eq!(wrong, refused(FAILED));

    let (status, headers, body) = app
        .post(uri, credentials(json!({ "captchaToken": GOOD })))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let cookies: Vec<&str> = headers
        .get_all(axum::http::header::SET_COOKIE)
        .iter()
        .filter_map(|c| c.to_str().ok())
        .collect();
    assert!(
        cookies.iter().any(|c| c.starts_with("user-token=")),
        "{cookies:?}"
    );
    Ok(())
}

/// Asking for a sign-in link asks for the captcha before an address is
/// counted or looked up: without one nothing is sent.
async fn asking_for_a_sign_in_link_asks_for_the_captcha() -> TestResult {
    let hcaptcha = FakeHCaptcha::start().await?;
    let app = cloud(&hcaptcha)?;
    // A server that can send email: one that cannot refuses the link whatever the captcha.
    sends_email(&app);
    app.store
        .upsert_user(user("ada@example.com", &password())?)
        .await?;
    let uri = "/api/identity/send-magic-link";
    let ask =
        |misc: Value| json!({ "data": { "email": "ada@example.com" }, "miscDataProps": misc });

    assert_eq!(answer(&app, uri, ask(json!({}))).await?, refused(MISSING));
    let wrong = answer(&app, uri, ask(json!({ "captchaToken": "made-up" }))).await?;
    assert_eq!(wrong, refused(FAILED));
    assert!(app.outbox().await?.is_empty());

    let (status, body) = answer(&app, uri, ask(json!({ "captchaToken": GOOD }))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let sent = app.outbox().await?;
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].to, "ada@example.com");
    assert_eq!(sent[0].kind, AccountMailKind::MagicLink);
    Ok(())
}

/// Asking for the SSO sign-in links of an address asks for the captcha
/// first too.
async fn asking_for_sso_sign_in_links_asks_for_the_captcha() -> TestResult {
    let hcaptcha = FakeHCaptcha::start().await?;
    let app = cloud(&hcaptcha)?;
    // A server that can send email: one that cannot refuses the links whatever the captcha.
    sends_email(&app);
    let uri = "/api/identity/send-sso-sign-in-links";
    let ask =
        |misc: Value| json!({ "data": { "email": "ada@example.com" }, "miscDataProps": misc });

    assert_eq!(answer(&app, uri, ask(json!({}))).await?, refused(MISSING));
    let wrong = answer(&app, uri, ask(json!({ "captchaToken": "made-up" }))).await?;
    assert_eq!(wrong, refused(FAILED));

    let (status, body) = answer(&app, uri, ask(json!({ "captchaToken": GOOD }))).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// Signing in with an emailed link asks for no captcha (Node's
/// `isMagicLinkFirstStep`): the link is the proof, and its page has none.
async fn a_sign_in_link_asks_for_no_captcha() -> TestResult {
    let hcaptcha = FakeHCaptcha::start().await?;
    let app = cloud(&hcaptcha)?;
    let body = json!({ "data": { "token": "not-a-link-anyone-was-sent" } });
    let (status, answer) = answer(&app, "/api/identity/login-with-magic-link", body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_ne!(answer, json!({ "error": MISSING }));
    assert_ne!(answer, json!({ "error": FAILED }));
    assert_eq!(hcaptcha.times_asked(), 0);
    Ok(())
}

/// A server that leaves captcha off asks for none, as before.
async fn with_captcha_off_no_route_asks_for_one() -> TestResult {
    let app = App::cloud()?;
    sends_email(&app);
    let (status, body) = answer(
        &app,
        "/api/identity/signup",
        sign_up("ada@example.com", json!({})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let ask = json!({ "data": { "email": "ada@example.com" } });
    let (status, body) = answer(&app, "/api/identity/send-magic-link", ask).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// A server whose email is set up, so the links it is asked for go out.
fn sends_email(app: &App) {
    app.store.set_server_email_config(Some(ServerEmailConfig {
        email_server_type: Some("Custom SMTP".to_string()),
        smtp_host: Some("smtp.example.com".to_string()),
        smtp_port: Some(587),
        smtp_from_email: Some("noreply@example.com".to_string()),
        smtp_from_name: Some("OneUptime".to_string()),
        ..Default::default()
    }));
}

ou_auth::twin_tests!(
    signing_up_asks_for_the_captcha,
    the_first_step_of_a_password_sign_in_asks_for_the_captcha,
    asking_for_a_sign_in_link_asks_for_the_captcha,
    asking_for_sso_sign_in_links_asks_for_the_captcha,
    a_sign_in_link_asks_for_no_captcha,
    with_captcha_off_no_route_asks_for_one,
);
