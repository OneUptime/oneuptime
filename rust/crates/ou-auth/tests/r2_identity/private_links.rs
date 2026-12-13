//! The emailed links of status pages', dashboards' and forms' private users,
//! kept as Node keeps them - only their hash, working for a while and once -
//! and the guards Node puts in front of the dashboard and form sign-ins
//! (#13899).

use crate::common::{App, TestResult, HOST, SECRET};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{AccountMail, AccountMailKind};
use ou_auth::crypto_tokens::PasswordHash;
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::router::{
    IdentityStore, PrivateResourceConfig, PrivateResourceKind, PrivateUserRecord,
};
use ou_auth::{AuthConfig, HttpProtocol};
use ou_config::EnvSource;
use ou_security::{ClientIpResolver, InMemoryRateLimitStore};
use serde_json::{json, Value};
use std::sync::Arc;

const ADA: &str = "ada@example.com";
const STATUS_PAGE: &str = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const DASHBOARD: &str = "1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e";
const FORM: &str = "2c3d4e5f-6a7b-4c8d-ae9f-1a2b3c4d5e6f";
const OTHER_DASHBOARD: &str = "3d4e5f6a-7b8c-4d9e-8f0a-2b3c4d5e6f7a";
const STATUS_PAGE_URL: &str = "https://status.example.com/";
const DASHBOARD_URL: &str = "https://oneuptime.example.com/public-dashboard/1b2c3d4e";
const FORM_URL: &str = "https://forms.example.com/f?ref=mail";

/// The password the private users here start with, made at run time.
fn password() -> String {
    ["Private", "User", "Password", "9"].join("-")
}

fn message(text: &str) -> Value {
    json!({ "message": text })
}

/// `kind`'s `resource_id` at `public_url`, named `name`, which signs its
/// visitors in with a password (and, for a status page, emailed links when
/// `links` is on), and its private user at `ADA`.
async fn seed(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    public_url: &str,
    links: bool,
) -> Result<PrivateUserRecord, Box<dyn std::error::Error>> {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource_id.to_string(),
        project_id: resource_id.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: public_url.to_string(),
        name: "Acme Status".to_string(),
        allow_magic_link_sign_in: links,
    });
    let salt = PasswordHash::generate_salt();
    let user = PrivateUserRecord {
        id: uuid::Uuid::new_v4().to_string(),
        kind,
        resource_id: resource_id.to_string(),
        project_id: resource_id.to_string(),
        email: ADA.to_string(),
        password_hash: PasswordHash::hash(&password(), &salt, SECRET)?,
        password_salt: Some(salt),
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    Ok(app.store.upsert_private_user(user).await?)
}

/// `kind`'s routes: where they are mounted, and how a request names the
/// resource (a status page's in its body, the others' in the path).
fn route(kind: PrivateResourceKind, name: &str, resource_id: &str) -> String {
    match kind {
        PrivateResourceKind::StatusPage => format!("/status-page/{name}"),
        PrivateResourceKind::Dashboard => {
            format!("/api/dashboard/private-user/{name}/{resource_id}")
        }
        PrivateResourceKind::Form => format!("/api/form/private-user/{name}/{resource_id}"),
    }
}

/// `data`, with the status page's id a status page's routes read from it.
fn body(kind: PrivateResourceKind, resource_id: &str, mut data: Value) -> Value {
    if kind == PrivateResourceKind::StatusPage {
        data["statusPageId"] = json!(resource_id);
    }
    json!({ "data": data })
}

/// The private user at `ADA` of `kind`'s `resource_id`, as kept.
async fn kept(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<PrivateUserRecord, Box<dyn std::error::Error>> {
    let found = app.store.find_private_user_by_email(kind, resource_id, ADA);
    Ok(found.await?.ok_or("no such private user")?)
}

/// The newest email.
async fn last_mail(app: &App) -> Result<AccountMail, Box<dyn std::error::Error>> {
    Ok(app.outbox().await?.pop().ok_or("no email")?)
}

/// Whether `at` is `lifetime` from now, give or take a minute.
fn is_in(at: Option<DateTime<Utc>>, lifetime: Duration) -> bool {
    at.is_some_and(|at| (at - (Utc::now() + lifetime)).num_seconds().abs() < 60)
}

/// The reset link `kind`'s forgot-password route emails `ADA`, with the
/// email it came in.
async fn ask_for_reset(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<(String, AccountMail), Box<dyn std::error::Error>> {
    let ask = body(kind, resource_id, json!({ "email": ADA }));
    let (status, _, answer) = app
        .post(&route(kind, "forgot-password", resource_id), ask)
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let mail = last_mail(app).await?;
    let link = mail.link.clone().ok_or("no link")?;
    let token = match link.split_once("resetPasswordToken=") {
        Some((_, token)) => token.to_string(),
        None => link.rsplit('/').next().unwrap_or_default().to_string(),
    };
    Ok((token, mail))
}

/// What `kind`'s reset route answers `token` and a new password with.
async fn reset(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    token: &str,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let new_password = format!("{}-new", password());
    let data = json!({ "resetPasswordToken": token, "password": new_password });
    let request = body(kind, resource_id, data);
    let (status, _, answer) = app
        .post(&route(kind, "reset-password", resource_id), request)
        .await?;
    Ok((status, answer))
}

async fn a_reset_link_is_emailed_and_kept_only_as_its_hash() -> TestResult {
    let app = App::new()?;
    let cases = [
        (
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
            STATUS_PAGE_URL,
        ),
        (PrivateResourceKind::Dashboard, DASHBOARD, DASHBOARD_URL),
        (PrivateResourceKind::Form, FORM, FORM_URL),
    ];
    for (kind, resource_id, public_url) in cases {
        seed(&app, kind, resource_id, public_url, false).await?;
        let (token, mail) = ask_for_reset(&app, kind, resource_id).await?;
        assert!(uuid::Uuid::parse_str(&token).is_ok(), "{kind:?}");
        let (mail_kind, link) = match kind {
            PrivateResourceKind::StatusPage => (
                AccountMailKind::StatusPageForgotPassword,
                format!("https://status.example.com/reset-password/{token}"),
            ),
            PrivateResourceKind::Dashboard => (
                AccountMailKind::PrivateUserForgotPassword,
                format!("{DASHBOARD_URL}/reset-password/{token}"),
            ),
            PrivateResourceKind::Form => (
                AccountMailKind::PrivateUserForgotPassword,
                format!("{FORM_URL}&resetPasswordToken={token}"),
            ),
        };
        assert_eq!(mail.kind, mail_kind);
        assert_eq!(mail.to, ADA);
        assert_eq!(mail.subject, "Password Reset Request for Acme Status");
        assert_eq!(mail.link, Some(link));

        let user = kept(&app, kind, resource_id).await?;
        let stored = user.reset_password_token.ok_or("no token kept")?;
        assert_ne!(stored, token);
        assert_eq!(stored, hash_link_token(&token, SECRET));
        assert!(is_in(user.reset_password_expires_at, Duration::days(1)));
    }

    // An address with no private user is answered alike, and sent nothing.
    let sent = app.outbox().await?.len();
    let ask = json!({ "data": { "email": "nobody@example.com" } });
    let (status, _, answer) = app
        .post(
            &route(PrivateResourceKind::Dashboard, "forgot-password", DASHBOARD),
            ask,
        )
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(app.outbox().await?.len(), sent);
    Ok(())
}

async fn a_reset_link_works_once_while_it_is_live_and_for_its_own_page() -> TestResult {
    // Node lets one address be sent five resets an hour, for all dashboards
    // and forms together; this asks for seven.
    let setting = "PUBLIC_MESSAGE_RATE_LIMIT_PRIVATE_USER_PASSWORD_RESETS_PER_CONTACT";
    let limits = MessageLimitConfig::from_env(&EnvSource::from_pairs([(setting, "7")]));
    let counts = Arc::new(InMemoryRateLimitStore::new());
    let limits = MessageLimits::new(counts, limits, ClientIpResolver::new(0));
    let app = App::with_message_limits(AuthConfig::new(HOST, HttpProtocol::Https, SECRET), limits)?;
    let invalid =
        "This password reset link has already been used or is not valid. Ask for a new link.";
    let expired =
        "This password reset link has expired. Reset links work for one day. Ask for a new link.";
    let cases = [
        (
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
            STATUS_PAGE_URL,
        ),
        (PrivateResourceKind::Dashboard, DASHBOARD, DASHBOARD_URL),
        (PrivateResourceKind::Form, FORM, FORM_URL),
    ];
    for (kind, resource_id, public_url) in cases {
        seed(&app, kind, resource_id, public_url, false).await?;
        let (token, _) = ask_for_reset(&app, kind, resource_id).await?;

        // What the stored hash is, is no link.
        let stored = kept(&app, kind, resource_id).await?.reset_password_token;
        let stored = stored.ok_or("no token kept")?;
        let answer = reset(&app, kind, resource_id, &stored).await?;
        assert_eq!(
            answer,
            (StatusCode::BAD_REQUEST, message(invalid)),
            "{kind:?}"
        );

        let answer = reset(&app, kind, resource_id, &token).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})), "{kind:?}");
        let user = kept(&app, kind, resource_id).await?;
        assert!(user.reset_password_token.is_none() && user.reset_password_expires_at.is_none());
        let answer = reset(&app, kind, resource_id, &token).await?;
        assert_eq!(
            answer,
            (StatusCode::BAD_REQUEST, message(invalid)),
            "{kind:?}"
        );

        // A link that has run out, or that keeps no end, does not work.
        for expires_at in [Some(Utc::now() - Duration::minutes(1)), None] {
            let (token, _) = ask_for_reset(&app, kind, resource_id).await?;
            let mut user = kept(&app, kind, resource_id).await?;
            user.reset_password_expires_at = expires_at;
            app.store.upsert_private_user(user).await?;
            let answer = reset(&app, kind, resource_id, &token).await?;
            assert_eq!(
                answer,
                (StatusCode::BAD_REQUEST, message(expired)),
                "{kind:?}"
            );
        }
    }

    // A dashboard's link does not work on another dashboard's page.
    let kind = PrivateResourceKind::Dashboard;
    seed(&app, kind, OTHER_DASHBOARD, DASHBOARD_URL, false).await?;
    let (token, _) = ask_for_reset(&app, kind, DASHBOARD).await?;
    let answer = reset(&app, kind, OTHER_DASHBOARD, &token).await?;
    assert_eq!(answer, (StatusCode::BAD_REQUEST, message(invalid)));

    // A reset that carries no token is told its link is incomplete.
    let incomplete = "This password reset link is incomplete. Open the link from the email again, or ask for a new one on the Forgot Password page.";
    let answer = reset(&app, kind, DASHBOARD, " ").await?;
    assert_eq!(answer, (StatusCode::BAD_REQUEST, message(incomplete)));
    Ok(())
}

/// What the status page's sign-in link route answers `token` with.
async fn sign_in_with_link(
    app: &App,
    status_page: &str,
    token: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let uri = format!("/status-page/login-with-magic-link/{status_page}");
    let (status, _, answer) = app.post(&uri, json!({ "token": token })).await?;
    Ok((status, answer))
}

async fn a_status_page_sign_in_link_is_kept_as_its_hash_and_works_once() -> TestResult {
    let app = App::new()?;
    let kind = PrivateResourceKind::StatusPage;
    seed(&app, kind, STATUS_PAGE, STATUS_PAGE_URL, true).await?;
    let ask = json!({ "data": { "statusPageId": STATUS_PAGE, "email": ADA } });
    let (status, _, answer) = app
        .post("/status-page/send-magic-link", ask.clone())
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));

    let mail = last_mail(&app).await?;
    assert_eq!(mail.kind, AccountMailKind::StatusPageMagicLink);
    assert_eq!(
        (mail.to.as_str(), mail.subject.as_str()),
        (ADA, "Sign in to Acme Status")
    );
    let link = mail.link.ok_or("no link")?;
    let token = link
        .strip_prefix("https://status.example.com/magic-link-login/")
        .ok_or("not the page's link")?;
    let user = kept(&app, kind, STATUS_PAGE).await?;
    let stored = user.magic_link_token.ok_or("no token kept")?;
    assert_eq!(stored, hash_link_token(token, SECRET));
    assert!(is_in(user.magic_link_expires_at, Duration::minutes(15)));

    let invalid = message(
        "This sign-in link has expired or has already been used. Please ask for a new one.",
    );
    let refused = (StatusCode::BAD_REQUEST, invalid);
    assert_eq!(
        sign_in_with_link(&app, STATUS_PAGE, json!(stored)).await?,
        refused
    );
    let (status, answer) = sign_in_with_link(&app, STATUS_PAGE, json!(token)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    // Node answers the private user it signed in, its tokens in cookies.
    let object_id = |id: &str| json!({ "_type": "ObjectID", "value": id });
    let private_user = json!({
        "_id": user.id,
        "projectId": object_id(STATUS_PAGE),
        "statusPageId": object_id(STATUS_PAGE),
        "email": { "_type": "Email", "value": ADA },
    });
    assert_eq!(answer, private_user);
    assert_eq!(
        sign_in_with_link(&app, STATUS_PAGE, json!(token)).await?,
        refused
    );

    // A link that has run out does not work, nor does a value no link holds.
    app.post("/status-page/send-magic-link", ask).await?;
    let link = last_mail(&app).await?.link.ok_or("no link")?;
    let token = link.rsplit('/').next().ok_or("no token")?.to_string();
    let mut user = kept(&app, kind, STATUS_PAGE).await?;
    user.magic_link_expires_at = Some(Utc::now() - Duration::seconds(1));
    app.store.upsert_private_user(user).await?;
    assert_eq!(
        sign_in_with_link(&app, STATUS_PAGE, json!(token)).await?,
        refused
    );
    for no_link in [json!("not-a-link"), json!(42), Value::Null] {
        assert_eq!(
            sign_in_with_link(&app, STATUS_PAGE, no_link).await?,
            refused
        );
    }
    let not_a_page = message("A valid Status Page ID is required.");
    let answer = sign_in_with_link(&app, "not-a-page", json!(token)).await?;
    assert_eq!(answer, (StatusCode::BAD_REQUEST, not_a_page));
    Ok(())
}

async fn a_status_page_offers_sign_in_links_only_when_turned_on() -> TestResult {
    let app = App::new()?;
    let kind = PrivateResourceKind::StatusPage;
    let user = seed(&app, kind, STATUS_PAGE, STATUS_PAGE_URL, false).await?;
    let token = uuid::Uuid::new_v4().to_string();
    let mut linked = user;
    linked.magic_link_token = Some(hash_link_token(&token, SECRET));
    linked.magic_link_expires_at = Some(Utc::now() + Duration::minutes(5));
    app.store.upsert_private_user(linked).await?;

    let page =
        |require_sign_in, allow_password_sign_in, allow_magic_link_sign_in| PrivateResourceConfig {
            kind,
            resource_id: STATUS_PAGE.to_string(),
            project_id: STATUS_PAGE.to_string(),
            require_sign_in,
            allow_password_sign_in,
            public_url: STATUS_PAGE_URL.to_string(),
            name: "Acme Status".to_string(),
            allow_magic_link_sign_in,
        };
    let cases = [
        (page(true, true, false), "Sign-in links are turned off for this status page. Please sign in with your email and password."),
        (page(true, false, true), "Status Page supports authentication by SSO. You cannot use a sign-in link for authentication."),
        (page(false, true, true), "Sign-in links are not available for this status page."),
    ];
    let ask = json!({ "data": { "statusPageId": STATUS_PAGE, "email": ADA } });
    for (config, refusal) in cases {
        app.store.seed_private_resource(config);
        let refused = (StatusCode::BAD_REQUEST, message(refusal));
        let (status, _, answer) = app
            .post("/status-page/send-magic-link", ask.clone())
            .await?;
        assert_eq!((status, answer), refused);
        assert_eq!(
            sign_in_with_link(&app, STATUS_PAGE, json!(token)).await?,
            refused
        );
    }
    let elsewhere = "4e5f6a7b-8c9d-4e0f-9a1b-3c4d5e6f7a8b";
    let ask = json!({ "data": { "statusPageId": elsewhere, "email": ADA } });
    let (status, _, answer) = app.post("/status-page/send-magic-link", ask).await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, message("Status Page not found"))
    );
    assert!(app.outbox().await?.is_empty());
    // The link was never spent.
    assert!(kept(&app, kind, STATUS_PAGE)
        .await?
        .magic_link_token
        .is_some());
    Ok(())
}

/// What `uri` answers a POST of `body`, sent as `content_type` with
/// `headers`: its status, its body, and whether it may be cached.
async fn send(
    app: &App,
    uri: &str,
    content_type: &str,
    headers: &[(&str, &str)],
) -> Result<(StatusCode, Value, bool), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, content_type);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = Body::from(json!({ "data": { "email": ADA } }).to_string());
    let (status, headers, bytes) = app.send(request.body(body)?).await?;
    let answer = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    let cached = headers.get(header::CACHE_CONTROL).is_none();
    Ok((status, answer, cached))
}

async fn dashboard_and_form_sign_ins_refuse_what_their_own_page_did_not_send() -> TestResult {
    let app = App::new()?;
    let json_type = "application/json";
    let cases = [
        (PrivateResourceKind::Dashboard, DASHBOARD, "dashboard"),
        (PrivateResourceKind::Form, FORM, "form"),
    ];
    for (kind, resource_id, noun) in cases {
        seed(&app, kind, resource_id, DASHBOARD_URL, false).await?;
        let foreign = message(&format!(
            "This {noun} can only be signed in to from its own page."
        ));
        let not_json = message("The request must be a JSON object.");
        let routes = [
            ("login", true),
            ("logout", false),
            ("refresh-token", false),
            ("forgot-password", true),
            ("reset-password", true),
            ("exchange-login-code", true),
        ];
        for (name, takes_body) in routes {
            let uri = route(kind, name, resource_id);
            let host = ("host", "Pages.Example.com.");
            let refusals: [&[(&str, &str)]; 6] = [
                &[("sec-fetch-site", "cross-site")],
                &[("sec-fetch-site", "same-site")],
                &[("origin", "https://elsewhere.example.com"), host],
                &[("origin", "null"), host],
                &[
                    ("origin", "https://pages.example.com"),
                    ("host", "pages.example.com, x"),
                ],
                &[("origin", "https://pages.example.com")],
            ];
            for headers in refusals {
                let answer = send(&app, &uri, json_type, headers).await?;
                assert_eq!(
                    answer,
                    (StatusCode::FORBIDDEN, foreign.clone(), false),
                    "{uri} {headers:?}"
                );
            }
            // Its own page passes - as does a request no browser sent - on
            // to what comes next.
            let passes: [&[(&str, &str)]; 3] = [
                &[
                    ("sec-fetch-site", "same-origin"),
                    ("origin", "https://pages.example.com"),
                    host,
                ],
                &[("sec-fetch-site", "none")],
                &[],
            ];
            for headers in passes {
                let (status, answer, _) = send(&app, &uri, json_type, headers).await?;
                assert_ne!(status, StatusCode::FORBIDDEN, "{uri} {headers:?} {answer}");
            }
            let (status, answer, cached) = send(&app, &uri, "text/plain", &[]).await?;
            if takes_body {
                assert_eq!(
                    (status, answer, cached),
                    (StatusCode::BAD_REQUEST, not_json.clone(), false),
                    "{uri}"
                );
            } else {
                assert_ne!(answer, not_json, "{uri}");
            }
        }
        // What the sign-in page offers is read from anywhere.
        let uri = route(kind, "sign-in-methods", resource_id);
        let cross_site = [("sec-fetch-site", "cross-site")];
        let (status, _, _) = send(&app, &uri, json_type, &cross_site).await?;
        assert_eq!(status, StatusCode::OK);
    }
    Ok(())
}

async fn an_http2_request_names_its_host_in_its_authority() -> TestResult {
    let app = App::new()?;
    let kind = PrivateResourceKind::Dashboard;
    seed(&app, kind, DASHBOARD, DASHBOARD_URL, false).await?;
    let path = route(kind, "forgot-password", DASHBOARD);
    let ours = [("origin", "https://pages.example.com:8443")];
    let uri = format!("https://pages.example.com:8443{path}");
    let (status, answer, _) = send(&app, &uri, "application/json", &ours).await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    let theirs = [("origin", "https://elsewhere.example.com")];
    let (status, _, _) = send(&app, &uri, "application/json", &theirs).await?;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // A host no URL holds, or whose name is not text, is no host.
    for host in ["[::1", "\u{e9}.example.com"] {
        let request = Request::builder()
            .method(Method::POST)
            .uri(&path)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ORIGIN, "https://pages.example.com")
            .header(
                header::HOST,
                axum::http::HeaderValue::from_bytes(host.as_bytes())?,
            )
            .body(Body::from("{}"))?;
        let (status, _, _) = app.send(request).await?;
        assert_eq!(status, StatusCode::FORBIDDEN, "{host}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_reset_link_is_emailed_and_kept_only_as_its_hash,
    a_reset_link_works_once_while_it_is_live_and_for_its_own_page,
    a_status_page_sign_in_link_is_kept_as_its_hash_and_works_once,
    a_status_page_offers_sign_in_links_only_when_turned_on,
    dashboard_and_form_sign_ins_refuse_what_their_own_page_did_not_send,
    an_http2_request_names_its_host_in_its_authority,
);
