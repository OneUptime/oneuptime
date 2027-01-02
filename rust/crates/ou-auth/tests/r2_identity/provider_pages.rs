//! What Continue with Google and Sign in with Microsoft show the visitor
//! whose browser lands on their routes (#13940): Node's message page in
//! Node's words (`ProviderSignIn`, and the `userMessage`s of
//! `GoogleSignInError` and `MicrosoftSignInError`), never JSON, and never
//! what went wrong with the provider, which is logged. Once the server
//! offers the provider, the callback takes the sign-in's state cookie and
//! the sign-up's attribution cookie away, whatever it answers.

use crate::common::{user, App, Logs, TestResult, HOST, SECRET};
use crate::oidc_checks::{
    finish_on_page, start, Fallible, Provider, Rs256, Started, GOOGLE_KEYS, GOOGLE_TOKEN,
    MICROSOFT_KEYS, MICROSOFT_TOKEN,
};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use chrono::Utc;
use ou_auth::message_page;
use ou_auth::oidc::{GoogleSignInConfig, MicrosoftSignInConfig, MICROSOFT_CONSUMER_TENANT_ID};
use ou_auth::router::{GlobalAuthSettings, IdentityStore};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_security::disposable_email::{
    DISPOSABLE_EMAIL_SIGN_IN_TITLE, DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
};
use serde_json::{json, Value};
use std::sync::Arc;

pub const GOOGLE_CALLBACK: &str = "/api/identity/google/callback";
pub const MICROSOFT_CALLBACK: &str = "/api/identity/microsoft/callback";
const SSO_REQUIRED: &str = "This server requires single sign-on (SSO). Sign in with SSO instead.";
const TRY_AGAIN: &str =
    "Something went wrong. Please try again, or sign in with your email and password.";

/// A server that offers both providers, whose requests to them `idp`
/// answers with tokens `google` and `microsoft` sign.
pub struct Providers {
    pub app: App,
    idp: Arc<Provider>,
    google: Rs256,
    microsoft: Rs256,
}

impl Providers {
    pub fn new() -> Fallible<Self> {
        Self::on(false)
    }

    /// The same, on OneUptime's cloud (`is_billing_enabled`) or not.
    pub fn on(is_billing_enabled: bool) -> Fallible<Self> {
        let idp = Arc::new(Provider::default());
        let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
        config.is_billing_enabled = is_billing_enabled;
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
        let google = Rs256::new("g1")?;
        let microsoft = Rs256::new("m1")?;
        idp.set(GOOGLE_KEYS, &google.jwks())?;
        idp.set(MICROSOFT_KEYS, &microsoft.jwks())?;
        Ok(Self {
            app,
            idp,
            google,
            microsoft,
        })
    }

    /// The same server, to which no number of attempts is too many.
    pub fn without_attempt_limits(self) -> Fallible<Self> {
        let app = self.app.without_attempt_limits()?;
        Ok(Self { app, ..self })
    }

    /// Google's answer to the sign-in `started`: an ID token for `email`,
    /// with `claims` over the usual ones.
    pub fn google_answers(&self, started: &Started, email: &str, claims: Value) -> TestResult {
        let mut token = json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "g-ada",
            "nonce": started.nonce,
            "email": email,
            "email_verified": true,
            "hd": "example.com",
            "name": "Ada Lovelace",
            "exp": Utc::now().timestamp() + 300,
        });
        merge(&mut token, claims);
        let id_token = self.google.sign_as("g1", &token)?;
        self.idp.set(GOOGLE_TOKEN, &json!({ "id_token": id_token }))
    }

    /// Microsoft's answer to the sign-in `started`: a personal account's ID
    /// token, with `claims` over the usual ones.
    pub fn microsoft_answers(&self, started: &Started, claims: Value) -> TestResult {
        let tenant = MICROSOFT_CONSUMER_TENANT_ID;
        let mut token = json!({
            "tid": tenant,
            "iss": format!("https://login.microsoftonline.com/{tenant}/v2.0"),
            "aud": "microsoft-client",
            "oid": "m-ada",
            "nonce": started.nonce,
            "email": "ada@outlook.com",
            "exp": Utc::now().timestamp() + 300,
        });
        merge(&mut token, claims);
        let id_token = self.microsoft.sign_as("m1", &token)?;
        self.idp
            .set(MICROSOFT_TOKEN, &json!({ "id_token": id_token }))
    }

    /// Signs in with Google as `email`, and what the browser was answered.
    pub async fn google_sign_in(
        &self,
        email: &str,
        claims: Value,
    ) -> Fallible<(StatusCode, HeaderMap, String)> {
        let started = start(&self.app, "/api/identity/google/sign-in").await?;
        self.google_answers(&started, email, claims)?;
        finish_on_page(&self.app, GOOGLE_CALLBACK, &started).await
    }

    /// Signs in with Microsoft as `email`, and what the browser was answered.
    async fn microsoft_sign_in(&self, email: &str) -> Fallible<(StatusCode, HeaderMap, String)> {
        let started = start(&self.app, "/api/identity/microsoft/sign-in").await?;
        self.microsoft_answers(&started, json!({ "email": email }))?;
        finish_on_page(&self.app, MICROSOFT_CALLBACK, &started).await
    }

    /// Signs in as `email` with the provider at `path`, and what the browser was answered.
    pub async fn sign_in(
        &self,
        path: &str,
        email: &str,
    ) -> Fallible<(StatusCode, HeaderMap, String)> {
        match path {
            "google" => self.google_sign_in(email, json!({})).await,
            "microsoft" => self.microsoft_sign_in(email).await,
            _ => Err(format!("no provider at {path}").into()),
        }
    }

    async fn get(
        &self,
        uri: &str,
        cookie: Option<&str>,
    ) -> Fallible<(StatusCode, HeaderMap, String)> {
        let mut request = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::HOST, HOST);
        if let Some(cookie) = cookie {
            request = request.header(header::COOKIE, cookie);
        }
        let (status, headers, body) = self.app.send(request.body(Body::empty())?).await?;
        Ok((status, headers, String::from_utf8(body)?))
    }
}

/// `claims` written over `token`'s; a null takes a claim away.
fn merge(token: &mut Value, claims: Value) {
    let (Some(token), Value::Object(claims)) = (token.as_object_mut(), claims) else {
        return;
    };
    for (name, value) in claims {
        if value.is_null() {
            token.remove(&name);
        } else {
            token.insert(name, value);
        }
    }
}

pub fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .map(str::to_string)
        .collect()
}

/// What Node's callback sets once the server offers the provider at
/// `path`: its state cookie and the attribution cookie taken away
/// (`CookieUtil.removeCookie`), here over https.
fn spent(path: &str) -> Vec<String> {
    let gone = "Expires=Thu, 01 Jan 1970 00:00:00 GMT; Secure; SameSite=Lax";
    vec![
        format!("oneuptime-{path}-sign-in=; Path=/identity/{path}; {gone}"),
        format!("oneuptime-sign-in-attribution=; Path=/identity; {gone}"),
    ]
}

/// Node's page with `title` and `message`, as an answer: 200, HTML, kept
/// by nothing on the way.
pub fn assert_page(answer: &(StatusCode, HeaderMap, String), title: &str, message: &str) {
    let (status, headers, page) = answer;
    assert_eq!(*status, StatusCode::OK, "{page}");
    assert_eq!(page, &message_page::render(title, message));
    let header = |name| headers.get(name).and_then(|value| value.to_str().ok());
    assert_eq!(
        header(header::CONTENT_TYPE),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        header(header::CACHE_CONTROL),
        Some("no-store, no-cache, must-revalidate")
    );
}

/// `renderNotOffered`: a provider this server has no app for, at either
/// route. Nothing is taken away: Node answers before it does.
async fn a_provider_the_server_does_not_offer_is_shown_nodes_page() -> TestResult {
    let app = App::new()?;
    for (name, path) in [("Google", "google"), ("Microsoft", "microsoft")] {
        for route in ["sign-in", "callback?code=c&state=s"] {
            let request = Request::builder()
                .method(Method::GET)
                .uri(format!("/api/identity/{path}/{route}"))
                .body(Body::empty())?;
            let (status, headers, body) = app.send(request).await?;
            let answer = (status, headers, String::from_utf8(body)?);
            assert_page(
                &answer,
                &format!("Sign in with {name} is not available."),
                &format!("This OneUptime server does not offer Sign in with {name}. Please sign in with your email and password."),
            );
            assert_eq!(set_cookies(&answer.1), Vec::<String>::new());
        }
    }
    Ok(())
}

/// `refuseWhileSsoIsRequired`: no provider signs anyone in while the server
/// requires single sign-on - not one started before it was turned on -
/// nor while that cannot be read.
async fn no_provider_signs_anyone_in_while_sso_is_required() -> TestResult {
    let providers = Providers::new()?;
    let app = &providers.app;
    let before = start(app, "/api/identity/google/sign-in").await?;
    providers.google_answers(&before, "ada@example.com", json!({}))?;

    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    let refused = providers.get("/api/identity/google/sign-in", None).await?;
    assert_page(&refused, "Sign in with SSO instead.", SSO_REQUIRED);
    assert_eq!(set_cookies(&refused.1), Vec::<String>::new());
    let refused = finish_on_page(app, GOOGLE_CALLBACK, &before).await?;
    assert_page(&refused, "Sign in with SSO instead.", SSO_REQUIRED);
    assert_eq!(set_cookies(&refused.1), spent("google"));

    app.store.set_global_settings(GlobalAuthSettings {
        simulate_config_outage: true,
        ..GlobalAuthSettings::default()
    });
    let unread = "Something went wrong. Please try again in a moment.";
    let refused = providers
        .get("/api/identity/microsoft/sign-in", None)
        .await?;
    assert_page(&refused, "We could not sign you in with Microsoft.", unread);
    let refused = finish_on_page(app, GOOGLE_CALLBACK, &before).await?;
    assert_page(&refused, "We could not sign you in with Google.", unread);
    assert_eq!(set_cookies(&refused.1), spent("google"));

    app.store.set_global_settings(GlobalAuthSettings::default());
    assert!(app
        .store
        .find_user_by_email("ada@example.com")
        .await?
        .is_none());
    Ok(())
}

/// A sign-in the visitor cancelled at the provider, or whose state is not
/// this browser's - none, another sign-in's, or without a code - is told
/// so, and its cookies are taken away.
async fn a_sign_in_that_came_back_unfinished_is_told_why() -> TestResult {
    let providers = Providers::new()?;
    let app = &providers.app;
    let started = start(app, "/api/identity/microsoft/sign-in").await?;
    let cookie = Some(started.cookie.as_str());
    let state = &started.state;

    let cancelled = format!("{MICROSOFT_CALLBACK}?error=access_denied&state={state}");
    let answer = providers.get(&cancelled, cookie).await?;
    assert_page(
        &answer,
        "Sign in was cancelled.",
        "Microsoft did not sign you in. Please try again, or sign in with your email and password.",
    );
    assert_eq!(set_cookies(&answer.1), spent("microsoft"));

    let expired = "Please start signing in with Microsoft again.";
    for (uri, cookie) in [
        (format!("{MICROSOFT_CALLBACK}?code=c&state={state}"), None),
        (format!("{MICROSOFT_CALLBACK}?code=c&state=another"), cookie),
        (format!("{MICROSOFT_CALLBACK}?code=c"), cookie),
        (format!("{MICROSOFT_CALLBACK}?state={state}"), cookie),
        (
            format!("{MICROSOFT_CALLBACK}?code=c&state={state}"),
            Some("oneuptime-microsoft-sign-in=not-a-token"),
        ),
    ] {
        let answer = providers.get(&uri, cookie).await?;
        assert_page(&answer, "Your sign-in expired.", expired);
        assert_eq!(set_cookies(&answer.1), spent("microsoft"), "{uri}");
    }
    Ok(())
}

/// What went wrong between this server and the provider is logged, and the
/// visitor is told to try again - or, for what is about their own account,
/// the provider's words for it.
async fn what_went_wrong_with_the_provider_is_logged_not_shown() -> TestResult {
    let providers = Providers::new()?;
    let app = &providers.app;
    app.store
        .upsert_user(user("admin@example.com", "Admin-Password-1")?)
        .await?;

    let started = start(app, "/api/identity/google/sign-in").await?;
    providers
        .idp
        .set(GOOGLE_TOKEN, &json!({ "error": "invalid_grant" }))?;
    let (logs, recording) = Logs::record();
    let answer = finish_on_page(app, GOOGLE_CALLBACK, &started).await?;
    drop(recording);
    let title = "We could not sign you in with Google.";
    let words = "We could not sign you in with Google. Please try again, or sign in with your email and password.";
    assert_page(&answer, title, words);
    assert!(logs.text().contains("Missing id_token."), "{}", logs.text());
    assert!(!answer.2.contains("id_token"));
    assert_eq!(set_cookies(&answer.1), spent("google"));

    let unverified = json!({ "email_verified": false });
    let answer = providers
        .google_sign_in("ada@example.com", unverified)
        .await?;
    assert_page(
        &answer,
        title,
        "Google has not verified your Google account's email address, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
    );
    let elsewhere = json!({ "hd": null });
    let answer = providers
        .google_sign_in("ada@example.com", elsewhere)
        .await?;
    assert_page(
        &answer,
        title,
        "Your Google account uses an email address from another provider, which Google cannot confirm is still yours, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
    );
    let started = start(app, "/api/identity/microsoft/sign-in").await?;
    providers.microsoft_answers(&started, json!({ "email": null }))?;
    let answer = finish_on_page(app, MICROSOFT_CALLBACK, &started).await?;
    assert_page(
        &answer,
        "We could not sign you in with Microsoft.",
        "Your Microsoft account did not share an email address with OneUptime. Please sign in with your email and password.",
    );

    // What fails on this server's side past the provider is "something".
    app.store.simulate_account_store_outage(true);
    let (logs, recording) = Logs::record();
    let answer = providers
        .google_sign_in("ada@example.com", json!({}))
        .await?;
    drop(recording);
    app.store.simulate_account_store_outage(false);
    assert_page(&answer, title, TRY_AGAIN);
    assert!(
        logs.text().contains("The accounts could not be counted."),
        "{}",
        logs.text()
    );
    assert_eq!(set_cookies(&answer.1), spent("google"));
    assert!(app
        .store
        .find_user_by_email("ada@example.com")
        .await?
        .is_none());
    Ok(())
}

/// `findOrCreateUser`: an account the provider may not sign in is shown why.
async fn an_account_a_provider_may_not_sign_in_is_shown_why() -> TestResult {
    let providers = Providers::new()?;
    let app = &providers.app;
    let mut blocked = user("blocked@example.com", "Blocked-Password-1")?;
    blocked.is_blocked = true;
    let mut second_step = user("second@example.com", "Second-Password-1")?;
    second_step.enable_two_factor_auth = true;
    let mut admin = user("admin@example.com", "Admin-Password-1")?;
    admin.is_master_admin = true;
    for account in [blocked, second_step, admin] {
        app.store.upsert_user(account).await?;
    }
    let password_please = (
        "Please sign in with your password.",
        "This OneUptime account signs in with its email and password, and its second factor where it has one, rather than with Google.",
    );
    for (email, (title, message)) in [
        (
            "blocked@example.com",
            (
                "Account blocked.",
                "Your account has been blocked. Please contact your administrator.",
            ),
        ),
        ("second@example.com", password_please),
        ("admin@example.com", password_please),
    ] {
        let answer = providers.google_sign_in(email, json!({})).await?;
        assert_page(&answer, title, message);
        assert_eq!(set_cookies(&answer.1), spent("google"), "{email}");
    }
    assert_eq!(app.outbox().await?.len(), 0);

    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        ..GlobalAuthSettings::default()
    });
    let answer = providers
        .google_sign_in("newcomer@example.com", json!({}))
        .await?;
    assert_page(
        &answer,
        "Sign up is disabled.",
        "Sign up is disabled on this OneUptime server. Please contact your server admin.",
    );
    assert!(app
        .store
        .find_user_by_email("newcomer@example.com")
        .await?
        .is_none());
    Ok(())
}

/// A sign-in that made its account ends on the Dashboard marked as a
/// sign-up with its provider (`SignedUpWithQueryParam`); one that did not
/// is not marked.
async fn a_sign_up_through_a_provider_is_marked_for_the_dashboard() -> TestResult {
    let providers = Providers::new()?;
    let app = &providers.app;
    app.store
        .upsert_user(user("admin@example.com", "Admin-Password-1")?)
        .await?;
    for (email, to) in [
        ("ada@example.com", "/dashboard?signed_up_with=google"),
        ("ada@example.com", "/dashboard"),
    ] {
        let (status, headers, _) = providers.google_sign_in(email, json!({})).await?;
        assert_eq!(status, StatusCode::FOUND);
        let location = headers.get(header::LOCATION).and_then(|v| v.to_str().ok());
        assert_eq!(location, Some(to));
        let cookies = set_cookies(&headers);
        assert!(
            cookies.iter().any(|c| c.starts_with("user-token=")),
            "{cookies:?}"
        );
        assert!(cookies.ends_with(&spent("google")), "{cookies:?}");
    }
    let (status, headers, _) = providers.microsoft_sign_in("ada@outlook.com").await?;
    assert_eq!(status, StatusCode::FOUND);
    let location = headers.get(header::LOCATION).and_then(|v| v.to_str().ok());
    assert_eq!(location, Some("/dashboard?signed_up_with=microsoft"));
    // Node's provider sign-ins (`ProviderSignIn`) build no one's permissions.
    assert_eq!(app.refreshed.users(), Vec::<String>::new());
    Ok(())
}

/// Where a sign-in with a provider ended: the page its answer sends the
/// browser to.
pub fn location(headers: &HeaderMap) -> Option<&str> {
    headers.get(header::LOCATION).and_then(|v| v.to_str().ok())
}

/// OneUptime Cloud makes no account at a disposable email service
/// (`DisposableEmailDomain`), and a Google or Microsoft account can be made
/// for any address: a first sign-in with one at a disposable address shows
/// why on Node's page, and makes no account.
async fn on_cloud_a_provider_makes_no_account_at_a_disposable_address() -> TestResult {
    let providers = Providers::on(true)?;
    let app = &providers.app;
    for email in ["someone@euploading.com", "someone@mail.guerrillamail.com"] {
        let answer = providers.google_sign_in(email, json!({})).await?;
        assert_page(
            &answer,
            DISPOSABLE_EMAIL_SIGN_IN_TITLE,
            DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
        );
        assert_eq!(set_cookies(&answer.1), spent("google"), "{email}");
        assert!(
            app.store.find_user_by_email(email).await?.is_none(),
            "{email}"
        );
    }
    let answer = providers
        .microsoft_sign_in("someone@sharklasers.com")
        .await?;
    assert_page(
        &answer,
        DISPOSABLE_EMAIL_SIGN_IN_TITLE,
        DISPOSABLE_EMAIL_SIGN_UP_MESSAGE,
    );
    assert!(app
        .store
        .find_user_by_email("someone@sharklasers.com")
        .await?
        .is_none());
    assert!(app.outbox().await?.is_empty());
    Ok(())
}

/// The rule is about making accounts: one a disposable address already has
/// signs in with its provider as before.
async fn on_cloud_an_account_at_a_disposable_address_still_signs_in_with_a_provider() -> TestResult
{
    let providers = Providers::on(true)?;
    providers
        .app
        .store
        .upsert_user(user("someone@euploading.com", "Someone-Password-1")?)
        .await?;
    let (status, headers, _) = providers
        .google_sign_in("someone@euploading.com", json!({}))
        .await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(location(&headers), Some("/dashboard"));
    Ok(())
}

/// Any other address gets its account on OneUptime Cloud as before, and a
/// self-hosted server, which makes its own rules about who signs up, makes
/// one at a disposable address too.
async fn a_provider_still_makes_an_account_at_any_other_address_or_server() -> TestResult {
    let cloud = Providers::on(true)?;
    let (status, headers, _) = cloud.google_sign_in("ada@example.com", json!({})).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(location(&headers), Some("/dashboard?signed_up_with=google"));
    assert!(cloud
        .app
        .store
        .find_user_by_email("ada@example.com")
        .await?
        .is_some());

    let self_hosted = Providers::on(false)?;
    self_hosted
        .app
        .store
        .upsert_user(user("admin@example.com", "Admin-Password-1")?)
        .await?;
    let (status, headers, _) = self_hosted
        .google_sign_in("someone@euploading.com", json!({}))
        .await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(location(&headers), Some("/dashboard?signed_up_with=google"));
    assert!(self_hosted
        .app
        .store
        .find_user_by_email("someone@euploading.com")
        .await?
        .is_some());
    Ok(())
}

ou_auth::twin_tests!(
    on_cloud_a_provider_makes_no_account_at_a_disposable_address,
    on_cloud_an_account_at_a_disposable_address_still_signs_in_with_a_provider,
    a_provider_still_makes_an_account_at_any_other_address_or_server,
    a_provider_the_server_does_not_offer_is_shown_nodes_page,
    no_provider_signs_anyone_in_while_sso_is_required,
    a_sign_in_that_came_back_unfinished_is_told_why,
    what_went_wrong_with_the_provider_is_logged_not_shown,
    an_account_a_provider_may_not_sign_in_is_shown_why,
    a_sign_up_through_a_provider_is_marked_for_the_dashboard,
);
