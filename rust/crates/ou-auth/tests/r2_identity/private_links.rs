//! The emailed links of status pages', dashboards' and forms' private users,
//! kept as Node keeps them - only their hash, working for a while and once -
//! and the guards Node puts in front of the dashboard and form sign-ins
//! (#13899).

use crate::common::{saml_provider, App, Idp, TestResult, HOST, SECRET};
use crate::oidc_checks::{Es256, Provider, DISCOVERY, TOKEN};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{ExtendedAccountMail, ExtendedAccountMailKind};
use ou_auth::crypto_tokens::{cookie_names, PasswordHash};
use ou_auth::invitation_email_window::{
    InvitationEmailWindow, DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
};
use ou_auth::message_limits::{MessageLimitConfig, MessageLimits};
use ou_auth::oidc::{build_oidc_state_cookie, OidcScope, OidcStateCookiePayload};
use ou_auth::pg_store::IDENTITY_STORE_UNAVAILABLE_MESSAGE;
use ou_auth::private_user_invitations::IdentityPrivateUserInvitations;
use ou_auth::router::{
    IdentityStore, OidcProviderConfig, PrivateResourceConfig, PrivateResourceDetails,
    PrivateResourceKind, PrivateUserLink, PrivateUserRecord,
};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_config::EnvSource;
use ou_db_pg::private_user_invitations::{
    InvitationDecision, PrivateUserInvitation, PrivateUserInvitations, PrivateUserResource,
};
use ou_security::{ClientIpResolver, InMemoryRateLimitStore};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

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

/// The newest email, and the only one its request sent.
async fn last_mail(app: &App) -> Result<ExtendedAccountMail, Box<dyn std::error::Error>> {
    assert!(app.outbox().await?.is_empty());
    Ok(app.extended_outbox().await?.pop().ok_or("no email")?)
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
) -> Result<(String, ExtendedAccountMail), Box<dyn std::error::Error>> {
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
                ExtendedAccountMailKind::StatusPageForgotPassword,
                format!("https://status.example.com/reset-password/{token}"),
            ),
            PrivateResourceKind::Dashboard => (
                ExtendedAccountMailKind::PrivateUserForgotPassword,
                format!("{DASHBOARD_URL}/reset-password/{token}"),
            ),
            PrivateResourceKind::Form => (
                ExtendedAccountMailKind::PrivateUserForgotPassword,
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
    let sent = app.extended_outbox().await?.len();
    let ask = json!({ "data": { "email": "nobody@example.com" } });
    let (status, _, answer) = app
        .post(
            &route(PrivateResourceKind::Dashboard, "forgot-password", DASHBOARD),
            ask,
        )
        .await?;
    assert_eq!((status, answer), (StatusCode::OK, json!({})));
    assert_eq!(app.extended_outbox().await?.len(), sent);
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
    assert_eq!(mail.kind, ExtendedAccountMailKind::StatusPageMagicLink);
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

/// A dashboard's and a form's sign-in routes answer only the addresses their page is open to,
/// before they look at who is asked for; one that is not shared has no sign-in page.
async fn a_sign_in_page_answers_the_addresses_its_page_is_open_to() -> TestResult {
    let limits = MessageLimits::new(
        Arc::new(InMemoryRateLimitStore::new()),
        MessageLimitConfig::default(),
        ClientIpResolver::new(1),
    );
    let app = App::with_message_limits(AuthConfig::new(HOST, HttpProtocol::Https, SECRET), limits)?;
    for (kind, resource_id, public_url, blocked) in [
        (
            PrivateResourceKind::Dashboard,
            DASHBOARD,
            DASHBOARD_URL,
            "Your IP address 198.51.100.42 is blocked from accessing this dashboard.",
        ),
        (
            PrivateResourceKind::Form,
            FORM,
            FORM_URL,
            "This form can only be opened from an allowed network.",
        ),
    ] {
        seed(&app, kind, resource_id, public_url, false).await?;
        let mut details = PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: resource_id.to_string(),
                project_id: resource_id.to_string(),
                require_sign_in: true,
                allow_password_sign_in: true,
                allow_magic_link_sign_in: false,
                public_url: public_url.to_string(),
                name: "Acme".to_string(),
            },
            is_archived: false,
            has_master_password: false,
            ip_allowlist: vec!["203.0.113.0/24".to_string()],
            logo_url: None,
            smtp_config_id: None,
        };
        app.store.seed_private_resource_details(details.clone());
        let ask = |name: &str, address: &str| {
            Request::builder()
                .method(Method::POST)
                .uri(route(kind, name, resource_id))
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", address)
                .body(Body::from(
                    json!({ "data": { "email": ADA, "password": password() } }).to_string(),
                ))
        };
        for name in ["login", "forgot-password", "sign-in-methods"] {
            let (status, _, bytes) = app.send(ask(name, "198.51.100.42")?).await?;
            let answer: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            assert_eq!(
                (status, answer),
                (StatusCode::FORBIDDEN, message(blocked)),
                "{kind:?} {name}"
            );
            let (status, _, bytes) = app.send(ask(name, "203.0.113.9")?).await?;
            let answer = String::from_utf8_lossy(&bytes);
            assert_eq!(status, StatusCode::OK, "{kind:?} {name} {answer}");
        }
        // Nobody was mailed from the address that was refused.
        assert_eq!(
            app.extended_outbox().await?.len(),
            if kind == PrivateResourceKind::Dashboard {
                1
            } else {
                2
            }
        );
        details.is_archived = true;
        app.store.seed_private_resource_details(details);
        let (status, _, _) = app.send(ask("login", "203.0.113.9")?).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{kind:?}");
    }
    Ok(())
}

/// The cookies `headers` set, each as `name=value; attributes`.
fn set_cookies(headers: &HeaderMap) -> Vec<String> {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|cookie| cookie.to_str().ok())
        .map(str::to_string)
        .collect()
}

/// A sign-out whose session could not be ended is answered as the failure it is, its cookies
/// taken away all the same; once it can be ended, the same session is over.
async fn a_sign_out_that_ends_nothing_says_so() -> TestResult {
    let app = App::new()?;
    for (kind, resource_id, public_url) in [
        (
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
            STATUS_PAGE_URL,
        ),
        (PrivateResourceKind::Dashboard, DASHBOARD, DASHBOARD_URL),
        (PrivateResourceKind::Form, FORM, FORM_URL),
    ] {
        seed(&app, kind, resource_id, public_url, false).await?;
        let signed_in = app
            .post(
                &route(kind, "login", resource_id),
                body(
                    kind,
                    resource_id,
                    json!({ "email": ADA, "password": password() }),
                ),
            )
            .await?;
        assert_eq!(signed_in.0, StatusCode::OK, "{kind:?} {}", signed_in.2);
        let cookies = set_cookies(&signed_in.1);
        // What signs a dashboard's or a form's reader in goes to that page alone.
        if kind != PrivateResourceKind::StatusPage {
            assert!(
                cookies
                    .iter()
                    .all(|cookie| cookie.contains("; SameSite=Strict")),
                "{kind:?} {cookies:?}"
            );
        }
        let held = cookies
            .iter()
            .filter_map(|cookie| cookie.split(';').next())
            .collect::<Vec<_>>()
            .join("; ");
        let sign_out = || {
            let path = match kind {
                PrivateResourceKind::StatusPage => format!("/status-page/logout/{resource_id}"),
                _ => route(kind, "logout", resource_id),
            };
            Request::builder()
                .method(Method::POST)
                .uri(path)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &held)
                .body(Body::from("{}"))
        };
        app.store.simulate_session_revocation_outage(true);
        let (status, headers, answer) = app.send(sign_out()?).await?;
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{kind:?}");
        assert_ne!(answer, json!({}), "{kind:?}");
        let removed = set_cookies(&headers);
        assert!(!removed.is_empty(), "{kind:?}");
        assert!(
            removed.iter().all(|cookie| cookie.contains("=; ")),
            "{kind:?} {removed:?}"
        );

        app.store.simulate_session_revocation_outage(false);
        let (status, _, answer) = app.send(sign_out()?).await?;
        assert_eq!(status, StatusCode::OK, "{kind:?}");
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(answer, json!({}), "{kind:?}");
    }
    Ok(())
}

async fn private_password_reset_enforces_rule_revokes_sessions_ends_window_and_emails_password_changed(
) -> TestResult {
    let limits = MessageLimits::new(
        Arc::new(InMemoryRateLimitStore::new()),
        MessageLimitConfig::default(),
        ClientIpResolver::new(1),
    );
    let app = App::with_message_limits(AuthConfig::new(HOST, HttpProtocol::Https, SECRET), limits)?;
    let smtp_id = "6f7a8b9c-0d1e-4f2a-8b3c-4d5e6f7a8b9c";
    let expected_logo = format!("https://{HOST}/status-page-api/logo/{STATUS_PAGE}");

    let cases = [
        (
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
            STATUS_PAGE_URL,
            ExtendedAccountMailKind::StatusPageForgotPassword,
            ExtendedAccountMailKind::StatusPagePasswordChanged,
        ),
        (
            PrivateResourceKind::Dashboard,
            DASHBOARD,
            DASHBOARD_URL,
            ExtendedAccountMailKind::PrivateUserForgotPassword,
            ExtendedAccountMailKind::PrivateUserPasswordChanged,
        ),
        (
            PrivateResourceKind::Form,
            FORM,
            FORM_URL,
            ExtendedAccountMailKind::PrivateUserForgotPassword,
            ExtendedAccountMailKind::PrivateUserPasswordChanged,
        ),
    ];

    for (kind, resource_id, public_url, forgot_ext_kind, changed_ext_kind) in cases {
        let details = PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: resource_id.to_string(),
                project_id: resource_id.to_string(),
                require_sign_in: true,
                allow_password_sign_in: true,
                allow_magic_link_sign_in: kind == PrivateResourceKind::StatusPage,
                public_url: public_url.to_string(),
                name: "Acme Status".to_string(),
            },
            is_archived: false,
            has_master_password: false,
            ip_allowlist: Vec::new(),
            logo_url: (kind == PrivateResourceKind::StatusPage).then(|| expected_logo.clone()),
            smtp_config_id: (kind == PrivateResourceKind::StatusPage).then(|| smtp_id.to_string()),
        };
        app.store.seed_private_resource_details(details);
        let salt = PasswordHash::generate_salt();
        app.store
            .upsert_private_user(PrivateUserRecord {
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
            })
            .await?;

        // Create two active private sessions to verify reset revokes ALL of them.
        let mut session_cookies = Vec::new();
        for _ in 0..2 {
            let login_body = body(
                kind,
                resource_id,
                json!({ "email": ADA, "password": password() }),
            );
            let (st, hdrs, ans) = app
                .post(&route(kind, "login", resource_id), login_body)
                .await?;
            assert_eq!(st, StatusCode::OK, "{kind:?} login failed: {ans}");
            let cookie_str = hdrs
                .get_all(header::SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .filter_map(|c| c.split(';').next())
                .collect::<Vec<_>>()
                .join("; ");
            session_cookies.push(cookie_str);
        }

        // For StatusPage, claim an invitation email window and also issue a magic link
        // so we can assert both are cleared by password reset.
        let mut pre_reset_magic_token = None;
        if kind == PrivateResourceKind::StatusPage {
            let claim = InvitationEmailWindow::claim_for_status_page(
                &*app.state.challenges,
                resource_id,
                ADA,
                DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
            )
            .await;
            assert!(claim.is_claimed);
            let ask_ml = json!({ "data": { "statusPageId": resource_id, "email": ADA } });
            let (st, _, _) = app.post("/status-page/send-magic-link", ask_ml).await?;
            assert_eq!(st, StatusCode::OK);
            let ml_mail = last_mail(&app).await?;
            let link = ml_mail.link.ok_or("no magic link")?;
            pre_reset_magic_token = Some(link.rsplit('/').next().unwrap_or_default().to_string());
        }

        // Request forgot-password with UA + forwarded IP headers.
        let req = Request::builder()
            .method(Method::POST)
            .uri(route(kind, "forgot-password", resource_id))
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::USER_AGENT,
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Chrome/120.0.0.0 Safari/537.36",
            )
            .header("x-forwarded-for", "198.51.100.42")
            .body(Body::from(
                body(kind, resource_id, json!({ "email": ADA })).to_string(),
            ))?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, StatusCode::OK, "{kind:?}");

        let reset_mail = last_mail(&app).await?;
        let reset_link = reset_mail.link.ok_or("no reset link")?;
        let reset_token = match reset_link.split_once("resetPasswordToken=") {
            Some((_, tok)) => tok.to_string(),
            None => reset_link
                .rsplit('/')
                .next()
                .unwrap_or_default()
                .to_string(),
        };

        let ext_before = app.extended_outbox().await?;
        let forgot_ext = ext_before
            .iter()
            .rev()
            .find(|m| m.kind == forgot_ext_kind)
            .ok_or("missing forgot extended mail")?;
        assert_eq!(forgot_ext.to, ADA);
        assert_eq!(forgot_ext.resource_name.as_deref(), Some("Acme Status"));
        assert_eq!(forgot_ext.home_url.as_deref(), Some(public_url));
        let origin = forgot_ext.origin.as_ref().ok_or("missing origin")?;
        assert_eq!(origin.request_ip_address, "198.51.100.42");
        assert!(!origin.request_device.is_empty());
        if kind == PrivateResourceKind::StatusPage {
            let delivery = forgot_ext
                .status_page_delivery
                .as_ref()
                .ok_or("missing status page delivery")?;
            assert_eq!(delivery.logo_url.as_deref(), Some(expected_logo.as_str()));
            assert_eq!(delivery.smtp_config_id.as_deref(), Some(smtp_id));
        }

        // Weak password is rejected WITHOUT consuming the reset token or revoking sessions.
        let weak_req = body(
            kind,
            resource_id,
            json!({ "resetPasswordToken": reset_token, "password": "too-short" }),
        );
        let (st, _, ans) = app
            .post(&route(kind, "reset-password", resource_id), weak_req)
            .await?;
        assert_eq!(
            (st, ans),
            (
                StatusCode::BAD_REQUEST,
                message("Password must be at least 15 characters.")
            ),
            "{kind:?}"
        );

        let predictable_req = body(
            kind,
            resource_id,
            json!({ "resetPasswordToken": reset_token, "password": "password1234567890" }),
        );
        let (st, _, ans) = app
            .post(&route(kind, "reset-password", resource_id), predictable_req)
            .await?;
        assert_eq!(
            (st, ans),
            (
                StatusCode::BAD_REQUEST,
                message("Choose a less predictable password. Try a few unrelated words.")
            ),
            "{kind:?}"
        );

        // Strong password succeeds, revokes all sessions, clears magic link, ends window, emails "Password Changed.".
        let new_password = format!("{}-strong-reset", password());
        let reset_req = Request::builder()
            .method(Method::POST)
            .uri(route(kind, "reset-password", resource_id))
            .header(header::CONTENT_TYPE, "application/json")
            .header(
                header::USER_AGENT,
                "Mozilla/5.0 (Linux; Android 14) Firefox/125.0",
            )
            .header("x-forwarded-for", "203.0.113.77")
            .body(Body::from(
                body(
                    kind,
                    resource_id,
                    json!({ "resetPasswordToken": reset_token, "password": new_password }),
                )
                .to_string(),
            ))?;
        let (st, _, bytes) = app.send(reset_req).await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "{kind:?}: {}",
            String::from_utf8_lossy(&bytes)
        );

        // Both prior sessions are now revoked.
        let refresh_uri = match kind {
            PrivateResourceKind::StatusPage => format!("/status-page/refresh-token/{resource_id}"),
            _ => route(kind, "refresh-token", resource_id),
        };
        for cookie_str in &session_cookies {
            let refresh_req = Request::builder()
                .method(Method::POST)
                .uri(&refresh_uri)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, cookie_str)
                .body(Body::from("{}"))?;
            let (refresh_st, _, _) = app.send(refresh_req).await?;
            assert_eq!(
                refresh_st,
                StatusCode::UNAUTHORIZED,
                "{kind:?} session not revoked"
            );
        }

        // For StatusPage: pre-reset magic link was cleared and invitation window was ended.
        if let Some(ml_tok) = pre_reset_magic_token {
            let user_after = kept(&app, kind, resource_id).await?;
            assert!(user_after.magic_link_token.is_none());
            let (ml_st, _) = sign_in_with_link(&app, resource_id, json!(ml_tok)).await?;
            assert_eq!(ml_st, StatusCode::BAD_REQUEST);

            let reclaim = InvitationEmailWindow::claim_for_status_page(
                &*app.state.challenges,
                resource_id,
                ADA,
                DEFAULT_INVITATION_EMAIL_WINDOW_SECONDS,
            )
            .await;
            assert!(
                reclaim.is_claimed,
                "status-page invitation window should be ended by password reset"
            );
        }

        // "Password Changed." email was sent with request origin + status-page branding/SMTP.
        let ext_after = app.extended_outbox().await?;
        let changed = ext_after
            .iter()
            .rev()
            .find(|m| m.kind == changed_ext_kind)
            .ok_or("missing Password Changed extended mail")?;
        assert_eq!(changed.to, ADA);
        assert_eq!(changed.subject, "Password Changed.");
        assert_eq!(changed.home_url.as_deref(), Some(public_url));
        assert_eq!(changed.resource_name.as_deref(), Some("Acme Status"));
        assert_eq!(changed.project_id.as_deref(), Some(resource_id));
        let changed_origin = changed.origin.as_ref().ok_or("missing changed origin")?;
        assert_eq!(changed_origin.request_ip_address, "203.0.113.77");
        if kind == PrivateResourceKind::StatusPage {
            let delivery = changed
                .status_page_delivery
                .as_ref()
                .ok_or("missing status page delivery")?;
            assert_eq!(delivery.logo_url.as_deref(), Some(expected_logo.as_str()));
            assert_eq!(delivery.smtp_config_id.as_deref(), Some(smtp_id));
        }
    }
    Ok(())
}

async fn private_resource_refusals_match_node_for_archived_master_password_and_sso_only(
) -> TestResult {
    let app = App::new()?;

    // 1. StatusPage: archived, master-password, public, SSO-only.
    let sp_base = PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: STATUS_PAGE.to_string(),
        project_id: STATUS_PAGE.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: true,
        public_url: STATUS_PAGE_URL.to_string(),
        name: "Acme Status".to_string(),
    };
    let sp_cases = [
        (
            PrivateResourceDetails {
                config: sp_base.clone(),
                is_archived: true,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "Status Page not found",
            "Status Page not found",
        ),
        (
            PrivateResourceDetails {
                config: sp_base.clone(),
                is_archived: false,
                has_master_password: true,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "Status Page does not allow private user password authentication.",
            "Sign-in links are not available for this status page.",
        ),
        (
            PrivateResourceDetails {
                config: PrivateResourceConfig {
                    allow_password_sign_in: false,
                    ..sp_base.clone()
                },
                is_archived: false,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "Status Page supports authentication by SSO. You cannot use email and password for authentication.",
            "Status Page supports authentication by SSO. You cannot use a sign-in link for authentication.",
        ),
    ];
    for (details, expected_status, pw_msg, ml_msg) in sp_cases {
        app.store.seed_private_resource_details(details);
        let fp = body(
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
            json!({ "email": ADA }),
        );
        let (st, _, ans) = app.post("/status-page/forgot-password", fp).await?;
        assert_eq!((st, ans), (expected_status, message(pw_msg)));

        let ml = json!({ "data": { "statusPageId": STATUS_PAGE, "email": ADA } });
        let (st, _, ans) = app.post("/status-page/send-magic-link", ml).await?;
        assert_eq!((st, ans), (expected_status, message(ml_msg)));
    }

    // 2. Dashboard: archived, no-sign-in, master-password, SSO-only.
    let dash_base = PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: DASHBOARD.to_string(),
        project_id: DASHBOARD.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
        public_url: DASHBOARD_URL.to_string(),
        name: "Acme Dash".to_string(),
    };
    let dash_cases = [
        (
            PrivateResourceDetails {
                config: dash_base.clone(),
                is_archived: true,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::NOT_FOUND,
            "Dashboard not found",
        ),
        // A dashboard that asks its visitors to sign in never takes its password instead
        // (`DashboardAccess`): one with a password asks no one to sign in.
        (
            PrivateResourceDetails {
                config: PrivateResourceConfig {
                    require_sign_in: false,
                    ..dash_base.clone()
                },
                is_archived: false,
                has_master_password: true,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "This dashboard does not ask its visitors to sign in. Open its link to view it.",
        ),
        (
            PrivateResourceDetails {
                config: PrivateResourceConfig {
                    allow_password_sign_in: false,
                    ..dash_base.clone()
                },
                is_archived: false,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "This dashboard signs its visitors in with single sign-on only. Use Sign in with SSO.",
        ),
    ];
    for (details, expected_status, expected_msg) in dash_cases {
        app.store.seed_private_resource_details(details);
        let fp = body(
            PrivateResourceKind::Dashboard,
            DASHBOARD,
            json!({ "email": ADA }),
        );
        let (st, _, ans) = app
            .post(
                &route(PrivateResourceKind::Dashboard, "forgot-password", DASHBOARD),
                fp,
            )
            .await?;
        assert_eq!((st, ans), (expected_status, message(expected_msg)));
    }

    // 3. Form: disabled, no-sign-in, SSO-only.
    let form_base = PrivateResourceConfig {
        kind: PrivateResourceKind::Form,
        resource_id: FORM.to_string(),
        project_id: FORM.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
        public_url: FORM_URL.to_string(),
        name: "Acme Form".to_string(),
    };
    let form_cases = [
        (
            PrivateResourceDetails {
                config: form_base.clone(),
                is_archived: true,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::NOT_FOUND,
            "This form is not available. It may have been turned off, or the link may be out of date.",
        ),
        (
            PrivateResourceDetails {
                config: PrivateResourceConfig {
                    require_sign_in: false,
                    ..form_base.clone()
                },
                is_archived: false,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "This form does not ask its visitors to sign in. Open its link to fill it in.",
        ),
        (
            PrivateResourceDetails {
                config: PrivateResourceConfig {
                    allow_password_sign_in: false,
                    ..form_base.clone()
                },
                is_archived: false,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url: None,
                smtp_config_id: None,
            },
            StatusCode::BAD_REQUEST,
            "This form signs its visitors in with single sign-on only. Use Sign in with SSO.",
        ),
    ];
    for (details, expected_status, expected_msg) in form_cases {
        app.store.seed_private_resource_details(details);
        let fp = body(PrivateResourceKind::Form, FORM, json!({ "email": ADA }));
        let (st, _, ans) = app
            .post(
                &route(PrivateResourceKind::Form, "forgot-password", FORM),
                fp,
            )
            .await?;
        assert_eq!((st, ans), (expected_status, message(expected_msg)));
    }

    Ok(())
}

/// Dashboard and Form SAML start/ACS, OIDC start/callback, `exchange-login-code`, and
/// `refresh-token` must enforce `sign_in_resource` gates (IP allowlist, archived state,
/// master-password mode) without JIT-provisioning private users, without spending login
/// codes, and clearing session cookies on gated refresh refusals (#16531).
async fn dashboard_and_form_sso_oidc_exchange_and_refresh_enforce_sign_in_resource_gates(
) -> TestResult {
    let idp_oidc = Arc::new(Provider::default());
    let key = Es256::new(&idp_oidc)?;
    let app = App::with_fetcher(
        AuthConfig::new(HOST, HttpProtocol::Https, SECRET),
        idp_oidc.clone(),
    )?;
    let idp_saml = Idp::new()?;

    for (kind, resource_id, public_url, slug, oidc_scope) in [
        (
            PrivateResourceKind::Dashboard,
            DASHBOARD,
            DASHBOARD_URL,
            "dashboard",
            OidcScope::Dashboard,
        ),
        (
            PrivateResourceKind::Form,
            FORM,
            FORM_URL,
            "form",
            OidcScope::Form,
        ),
    ] {
        let existing_user = seed(&app, kind, resource_id, public_url, false).await?;
        let saml_id = Uuid::new_v4().to_string();
        let oidc_id = Uuid::new_v4().to_string();
        let mut sp_cfg = saml_provider(&saml_id, &idp_saml, &[]);
        sp_cfg.owner_id = Some(resource_id.to_string());
        app.store.seed_saml_provider(sp_cfg);
        app.store.seed_oidc_provider(OidcProviderConfig {
            id: oidc_id.clone(),
            owner_id: Some(resource_id.to_string()),
            name: "Resource OIDC".to_string(),
            description: String::new(),
            is_enabled: true,
            discovery_url: DISCOVERY.to_string(),
            issuer_url: "https://idp.example.com".to_string(),
            authorization_endpoint: "https://idp.example.com/authorize".to_string(),
            client_id: "client-1".to_string(),
            client_secret: "client-secret".to_string(),
            scopes: "openid email".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: vec![],
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider: false,
            global_attachments: vec![],
        });

        let session = app
            .store
            .create_private_session(kind, resource_id, &existing_user.id)
            .await?;
        let refresh_cookie_name = match kind {
            PrivateResourceKind::Dashboard => {
                cookie_names::dashboard_private_user_refresh_token_cookie(resource_id)
            }
            PrivateResourceKind::Form => {
                cookie_names::form_private_user_refresh_token_cookie(resource_id)
            }
            PrivateResourceKind::StatusPage => {
                cookie_names::status_page_refresh_token_cookie(resource_id)
            }
        };
        let refresh_cookie = format!("{refresh_cookie_name}={}", session.refresh_token);

        let login_code = Uuid::new_v4().to_string();
        let challenge_key = format!("private-login-code-{kind:?}-{resource_id}-{login_code}");
        app.state
            .challenges
            .set(
                &challenge_key,
                existing_user.id.clone(),
                std::time::Duration::from_secs(300),
            )
            .await?;

        let sp = match kind {
            PrivateResourceKind::Dashboard => SamlServiceProvider::for_dashboard_sso(
                HttpProtocol::Https,
                HOST,
                resource_id,
                &saml_id,
            ),
            _ => {
                SamlServiceProvider::for_form_sso(HttpProtocol::Https, HOST, resource_id, &saml_id)
            }
        };

        let base_details = PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: resource_id.to_string(),
                project_id: resource_id.to_string(),
                require_sign_in: true,
                allow_password_sign_in: true,
                allow_magic_link_sign_in: false,
                public_url: public_url.to_string(),
                name: "Gated Resource".to_string(),
            },
            is_archived: false,
            has_master_password: false,
            ip_allowlist: vec!["203.0.113.0/24".to_string()],
            logo_url: None,
            smtp_config_id: None,
        };

        for (case, details_patch, ip, expected_status) in [
            (
                "blocked_ip",
                (false, false),
                "198.51.100.42",
                StatusCode::FORBIDDEN,
            ),
            (
                "archived",
                (true, false),
                "203.0.113.9",
                StatusCode::NOT_FOUND,
            ),
            (
                "master_password",
                (false, true),
                "203.0.113.9",
                StatusCode::BAD_REQUEST,
            ),
        ] {
            let mut details = base_details.clone();
            details.is_archived = details_patch.0;
            details.has_master_password = details_patch.1;
            details.config.require_sign_in = !details_patch.1;
            app.store.seed_private_resource_details(details);

            // 1. SAML start
            let req = Request::builder()
                .method(Method::GET)
                .uri(format!("/api/identity/{slug}-sso/{resource_id}/{saml_id}"))
                .header(header::HOST, HOST)
                .header("x-forwarded-for", ip)
                .body(Body::empty())?;
            let (st, _, _) = app.send(req).await?;
            assert_eq!(st, expected_status, "{kind:?} {case} saml start");

            // 2. SAML ACS (must not JIT-provision private user)
            let saml_email = format!("saml-{case}-{slug}@example.com");
            let saml_b64 = STANDARD.encode(idp_saml.response(&sp, &saml_email)?);
            let form_body = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("SAMLResponse", &saml_b64)
                .finish();
            let req = Request::builder()
                .method(Method::POST)
                .uri(format!(
                    "/api/identity/{slug}-idp-login/{resource_id}/{saml_id}"
                ))
                .header(header::HOST, HOST)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header("x-forwarded-for", ip)
                .body(Body::from(form_body))?;
            let (st, _, _) = app.send(req).await?;
            assert_eq!(st, expected_status, "{kind:?} {case} saml acs");
            assert!(
                app.store
                    .find_private_user_by_email(kind, resource_id, &saml_email)
                    .await?
                    .is_none(),
                "{kind:?} {case} SAML ACS must not JIT-provision blocked user"
            );

            // 3. OIDC start
            let req = Request::builder()
                .method(Method::GET)
                .uri(format!("/api/identity/{slug}-oidc/{resource_id}/{oidc_id}"))
                .header(header::HOST, HOST)
                .header("x-forwarded-for", ip)
                .body(Body::empty())?;
            let (st, _, _) = app.send(req).await?;
            assert_eq!(st, expected_status, "{kind:?} {case} oidc start");

            // 4. OIDC callback (must clear state cookie and not JIT-provision private user)
            let oidc_email = format!("oidc-{case}-{slug}@example.com");
            let state_payload = OidcStateCookiePayload {
                state: format!("st-{case}"),
                nonce: Uuid::new_v4().to_string(),
                code_verifier: "v".repeat(43),
                is_mobile: false,
                mobile_flow_id: None,
                sign_in_again_requested_at: None,
            };
            let now_ts = Utc::now().timestamp();
            let id_token = key.sign(&json!({
                "iss": "https://idp.example.com",
                "sub": format!("sub-{case}"),
                "aud": "client-1",
                "iat": now_ts,
                "exp": now_ts + 300,
                "nonce": state_payload.nonce,
                "email": oidc_email,
                "email_verified": true,
            }))?;
            idp_oidc.set(
                TOKEN,
                &json!({ "id_token": id_token, "access_token": "tok" }),
            )?;
            let oidc_cookie = build_oidc_state_cookie(
                &app.state.config.token_signing_key,
                oidc_scope,
                &oidc_id,
                &state_payload,
                HttpProtocol::Https,
                None,
            )?;
            let req = Request::builder()
                .method(Method::GET)
                .uri(format!(
                    "/api/identity/{slug}-oidc-callback/{resource_id}/{oidc_id}?code=c1&state={}",
                    state_payload.state
                ))
                .header(header::HOST, HOST)
                .header(
                    header::COOKIE,
                    format!("{}={}", oidc_cookie.name, oidc_cookie.value),
                )
                .header("x-forwarded-for", ip)
                .body(Body::empty())?;
            let (st, hdrs, _) = app.send(req).await?;
            assert_eq!(st, expected_status, "{kind:?} {case} oidc callback");
            let removed_prefix = format!("{}=;", oidc_cookie.name);
            assert!(
                set_cookies(&hdrs)
                    .iter()
                    .any(|c| c.starts_with(&removed_prefix)),
                "{kind:?} {case} OIDC callback must clear state cookie"
            );
            assert!(
                app.store
                    .find_private_user_by_email(kind, resource_id, &oidc_email)
                    .await?
                    .is_none(),
                "{kind:?} {case} OIDC callback must not JIT-provision blocked user"
            );

            // 5. Exchange login code (must refuse without spending the code)
            let req = Request::builder()
                .method(Method::POST)
                .uri(route(kind, "exchange-login-code", resource_id))
                .header(header::HOST, HOST)
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", ip)
                .body(Body::from(
                    json!({ "data": { "loginCode": login_code } }).to_string(),
                ))?;
            let (st, _, _) = app.send(req).await?;
            assert_eq!(st, expected_status, "{kind:?} {case} exchange-login-code");

            // 6. Refresh token (must refuse and clear private session cookies)
            let req = Request::builder()
                .method(Method::POST)
                .uri(route(kind, "refresh-token", resource_id))
                .header(header::HOST, HOST)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, refresh_cookie.as_str())
                .header("x-forwarded-for", ip)
                .body(Body::from("{}"))?;
            let (st, hdrs, _) = app.send(req).await?;
            assert_eq!(st, expected_status, "{kind:?} {case} refresh-token");
            let cleared_prefix = format!("{refresh_cookie_name}=;");
            assert!(
                set_cookies(&hdrs)
                    .iter()
                    .any(|c| c.starts_with(&cleared_prefix)),
                "{kind:?} {case} refresh-token must remove private session cookies"
            );
        }

        // Restoring active state from an allowed IP proves the login code was never spent above.
        app.store.seed_private_resource_details(base_details);
        let req = Request::builder()
            .method(Method::POST)
            .uri(route(kind, "exchange-login-code", resource_id))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", "203.0.113.9")
            .body(Body::from(
                json!({ "data": { "loginCode": login_code } }).to_string(),
            ))?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(
            st,
            StatusCode::OK,
            "{kind:?} unspent login code must succeed once gate allows it"
        );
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
    a_sign_in_page_answers_the_addresses_its_page_is_open_to,
    a_sign_out_that_ends_nothing_says_so,
    private_password_reset_enforces_rule_revokes_sessions_ends_window_and_emails_password_changed,
    private_resource_refusals_match_node_for_archived_master_password_and_sso_only,
    dashboard_and_form_sso_oidc_exchange_and_refresh_enforce_sign_in_resource_gates,
);

/// A private user the team adds is mailed their resource's invitation (Node's
/// `StatusPagePrivateUserService` and `PrivateUserServiceBase`): a status page's welcome, from the
/// page's SMTP server and with its logo, and a dashboard's or a form's invitation, each with the
/// link that sets the first password on the resource's own address. A status page mails one
/// address once an hour; a project sends one address ten invitations an hour, the eleventh
/// refused before anything is written.
#[tokio::test]
async fn a_private_user_the_team_adds_is_mailed_their_resources_invitation() -> TestResult {
    let app = App::new()?;
    for (kind, resource_id, public_url, logo_url, smtp_config_id) in [
        (
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
            STATUS_PAGE_URL,
            Some("https://oneuptime.example.com/status-page-api/logo/sp".to_string()),
            Some("smtp-1".to_string()),
        ),
        (
            PrivateResourceKind::Dashboard,
            DASHBOARD,
            DASHBOARD_URL,
            None,
            None,
        ),
        (PrivateResourceKind::Form, FORM, FORM_URL, None, None),
    ] {
        app.store
            .seed_private_resource_details(PrivateResourceDetails {
                config: PrivateResourceConfig {
                    kind,
                    resource_id: resource_id.to_string(),
                    project_id: "project-1".to_string(),
                    require_sign_in: true,
                    allow_password_sign_in: true,
                    allow_magic_link_sign_in: false,
                    public_url: public_url.to_string(),
                    name: "Acme".to_string(),
                },
                is_archived: false,
                has_master_password: false,
                ip_allowlist: Vec::new(),
                logo_url,
                smtp_config_id,
            });
    }
    let invitations = IdentityPrivateUserInvitations::new(
        Arc::clone(&app.state.store),
        Arc::clone(&app.state.challenges),
        Arc::clone(&app.state.mailer),
        Arc::clone(&app.state.message_limits),
    );
    for (kind, resource_id) in [
        (PrivateUserResource::StatusPage, STATUS_PAGE),
        (PrivateUserResource::Dashboard, DASHBOARD),
        (PrivateUserResource::Form, FORM),
    ] {
        let decided = invitations
            .decide(kind, "project-1", resource_id, ADA)
            .await?;
        assert!(matches!(decided, InvitationDecision::Send(_)), "{kind:?}");
        invitations
            .send(PrivateUserInvitation {
                kind,
                resource_id: resource_id.to_string(),
                email: ADA.to_string(),
                token: "tok en".to_string(),
            })
            .await;
    }
    let mailed = app.extended_outbox().await?;
    let summary: Vec<(ExtendedAccountMailKind, String, String, Option<String>)> = mailed
        .iter()
        .map(|mail| {
            (
                mail.kind,
                mail.to.clone(),
                mail.subject.clone(),
                mail.link.clone(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                ExtendedAccountMailKind::StatusPageInvitation,
                ADA.to_string(),
                "You have been invited to Acme".to_string(),
                Some("https://status.example.com/reset-password/tok en".to_string()),
            ),
            (
                ExtendedAccountMailKind::PrivateUserInvitation,
                ADA.to_string(),
                "You have been invited to Acme".to_string(),
                Some(format!("{DASHBOARD_URL}/reset-password/tok en")),
            ),
            (
                ExtendedAccountMailKind::PrivateUserInvitation,
                ADA.to_string(),
                "You have been invited to Acme".to_string(),
                Some(format!("{FORM_URL}&resetPasswordToken=tok%20en")),
            ),
        ]
    );
    // The status page's welcome goes from its SMTP server, with its logo.
    let delivery = mailed[0]
        .status_page_delivery
        .as_ref()
        .ok_or("status page delivery")?;
    assert_eq!(delivery.smtp_config_id.as_deref(), Some("smtp-1"));
    assert!(delivery.logo_url.is_some());
    assert!(mailed[1].status_page_delivery.is_none());

    // Mailed within the hour: the status page sends the address no second invitation.
    let again = invitations
        .decide(
            PrivateUserResource::StatusPage,
            "project-1",
            STATUS_PAGE,
            ADA,
        )
        .await?;
    assert!(matches!(again, InvitationDecision::AlreadySent));

    // Three invitations so far from the project to the address (the status page's, the
    // dashboard's and the form's); seven more reach its ten an hour, and the next is refused.
    for _ in 0..7 {
        let decided = invitations
            .decide(PrivateUserResource::Dashboard, "project-1", DASHBOARD, ADA)
            .await?;
        assert!(matches!(decided, InvitationDecision::Send(_)));
    }
    let refused = invitations
        .decide(PrivateUserResource::Dashboard, "project-1", DASHBOARD, ADA)
        .await;
    assert!(
        matches!(&refused, Err(ou_db_pg::DbError::TooManyRequestsWithRetryAfter { message, retry_after_secs: 1..=3600 })
            if message == &format!("Too many invitations were sent to {ADA} in the last hour. Please try again later.")),
        "{refused:?}"
    );
    Ok(())
}

/// The pages whose private users sign in with a password, and where each is.
const PAGES: [(PrivateResourceKind, &str, &str); 3] = [
    (
        PrivateResourceKind::StatusPage,
        STATUS_PAGE,
        STATUS_PAGE_URL,
    ),
    (PrivateResourceKind::Dashboard, DASHBOARD, DASHBOARD_URL),
    (PrivateResourceKind::Form, FORM, FORM_URL),
];

/// Whether the private user at `ADA` signs in to `kind`'s `resource_id` with `password`.
async fn signs_in(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    password: &str,
) -> Result<bool, Box<dyn std::error::Error>> {
    let given = json!({ "email": ADA, "password": password });
    let (status, _, _) = app
        .post(
            &route(kind, "login", resource_id),
            body(kind, resource_id, given),
        )
        .await?;
    Ok(status == StatusCode::OK)
}

/// A reset whose sessions could not be ended changes nothing and says to try again: the old
/// password and the link still work, and nobody is told of a new password.
async fn a_reset_that_cannot_end_the_sessions_changes_nothing() -> TestResult {
    let app = App::new()?;
    for (kind, resource_id, public_url) in PAGES {
        seed(&app, kind, resource_id, public_url, false).await?;
        let old = password();
        assert!(signs_in(&app, kind, resource_id, &old).await?, "{kind:?}");
        let (token, _) = ask_for_reset(&app, kind, resource_id).await?;
        let sent = app.extended_outbox().await?.len();

        app.store.simulate_session_revocation_outage(true);
        let answer = reset(&app, kind, resource_id, &token).await?;
        app.store.simulate_session_revocation_outage(false);
        let try_again = message(IDENTITY_STORE_UNAVAILABLE_MESSAGE);
        assert_eq!(
            answer,
            (StatusCode::SERVICE_UNAVAILABLE, try_again),
            "{kind:?}"
        );
        assert_eq!(app.extended_outbox().await?.len(), sent, "{kind:?}");
        assert!(signs_in(&app, kind, resource_id, &old).await?, "{kind:?}");

        let answer = reset(&app, kind, resource_id, &token).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})), "{kind:?}");
        assert!(!signs_in(&app, kind, resource_id, &old).await?, "{kind:?}");
    }
    Ok(())
}

/// Of two answers that hold the same reset link at the same moment one sets its password, and
/// the other is told that the link no longer works.
async fn one_reset_link_sets_one_password() -> TestResult {
    let app = App::new()?;
    let spent =
        "This password reset link has already been used or is not valid. Ask for a new link.";
    for (kind, resource_id, public_url) in PAGES {
        seed(&app, kind, resource_id, public_url, false).await?;
        let (token, _) = ask_for_reset(&app, kind, resource_id).await?;
        let read = kept(&app, kind, resource_id).await?;
        let path = route(kind, "reset-password", resource_id);
        let answer = |password: &str| {
            let given = json!({ "resetPasswordToken": token, "password": password });
            app.post(&path, body(kind, resource_id, given))
        };
        let [one, other] = ["one", "other"].map(|name| format!("{}-{name}", password()));
        let (first, second) = tokio::join!(answer(&one), answer(&other));
        let ((first, _, first_told), (second, _, second_told)) = (first?, second?);
        let (set, not_set, refused) = if first == StatusCode::OK {
            (one, other, (second, second_told))
        } else {
            (other, one, (first, first_told))
        };
        assert_eq!(
            refused,
            (StatusCode::BAD_REQUEST, message(spent)),
            "{kind:?}"
        );
        assert!(signs_in(&app, kind, resource_id, &set).await?, "{kind:?}");
        let is_set = signs_in(&app, kind, resource_id, &not_set).await?;
        assert!(!is_set, "{kind:?}");

        // Nor does whoever had read the link before it was used.
        let late = app.store.reset_private_user_password(&read, "late", "salt");
        assert!(late.await?.is_none(), "{kind:?}");
        assert!(signs_in(&app, kind, resource_id, &set).await?, "{kind:?}");
    }
    Ok(())
}

/// `#20891`: an invited private user, and one who has only ever used sign-in links
/// and asks for a password with "Forgot password", set a first password and are
/// not emailed "Password Changed."; once they have a password, a later reset is.
async fn a_first_private_password_does_not_email_password_changed() -> TestResult {
    let app = App::new()?;
    let changed = |mails: &[ExtendedAccountMail]| {
        mails
            .iter()
            .filter(|mail| {
                matches!(
                    mail.kind,
                    ExtendedAccountMailKind::StatusPagePasswordChanged
                        | ExtendedAccountMailKind::PrivateUserPasswordChanged
                )
            })
            .count()
    };
    for (kind, resource_id, public_url) in PAGES {
        let base = changed(&app.extended_outbox().await?);
        // A reader the team added: no password yet, and the invitation's reset link.
        seed(&app, kind, resource_id, public_url, false).await?;
        let invited = kept(&app, kind, resource_id).await?;
        app.store
            .upsert_private_user(PrivateUserRecord {
                password_hash: String::new(),
                password_salt: None,
                ..invited.clone()
            })
            .await?;
        let invitation_token = Uuid::new_v4().to_string();
        let invitation_hash = hash_link_token(&invitation_token, SECRET);
        let live = Utc::now() + Duration::days(1);
        app.store
            .keep_private_user_link(
                kind,
                &invited.id,
                PrivateUserLink::ResetPassword,
                &invitation_hash,
                live,
            )
            .await?
            .ok_or("invited user gone")?;
        assert_eq!(changed(&app.extended_outbox().await?), base, "{kind:?}");
        let answer = reset(&app, kind, resource_id, &invitation_token).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})), "{kind:?}");
        assert_eq!(changed(&app.extended_outbox().await?), base, "{kind:?}");
        let first = format!("{}-new", password());
        assert!(signs_in(&app, kind, resource_id, &first).await?, "{kind:?}");

        // A reader who never set a password asks for one with "Forgot password".
        let grace = "grace@example.com";
        app.store
            .upsert_private_user(PrivateUserRecord {
                id: Uuid::new_v4().to_string(),
                email: grace.to_string(),
                password_hash: String::new(),
                password_salt: None,
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
                ..invited.clone()
            })
            .await?;
        let ask = body(kind, resource_id, json!({ "email": grace }));
        let (status, _, body_answer) = app
            .post(&route(kind, "forgot-password", resource_id), ask)
            .await?;
        assert_eq!(
            (status, body_answer),
            (StatusCode::OK, json!({})),
            "{kind:?}"
        );
        let mails = app.extended_outbox().await?;
        let mail = mails.last().ok_or("no reset email")?;
        let link = mail.link.clone().ok_or("no reset link")?;
        let grace_token = match link.split_once("resetPasswordToken=") {
            Some((_, token)) => token.to_string(),
            None => link.rsplit('/').next().unwrap_or_default().to_string(),
        };
        let new_password = format!("{}-new", password());
        let given = json!({ "resetPasswordToken": grace_token, "password": new_password });
        let (status, _, answer) = app
            .post(
                &route(kind, "reset-password", resource_id),
                body(kind, resource_id, given),
            )
            .await?;
        assert_eq!((status, answer), (StatusCode::OK, json!({})), "{kind:?}");
        assert_eq!(changed(&app.extended_outbox().await?), base, "{kind:?}");
        assert!(
            signs_in(&app, kind, resource_id, &new_password).await?,
            "{kind:?}"
        );
        let gave = json!({ "email": grace, "password": new_password });
        let (status, _, _) = app
            .post(
                &route(kind, "login", resource_id),
                body(kind, resource_id, gave),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{kind:?}");

        // Now that they have a password, a reset still emails "Password Changed.".
        let (token, _) = ask_for_reset(&app, kind, resource_id).await?;
        let answer = reset(&app, kind, resource_id, &token).await?;
        assert_eq!(answer, (StatusCode::OK, json!({})), "{kind:?}");
        let mails = app.extended_outbox().await?;
        assert_eq!(changed(&mails), base + 1, "{kind:?}");
        let sent = mails
            .iter()
            .rev()
            .find(|mail| {
                matches!(
                    mail.kind,
                    ExtendedAccountMailKind::StatusPagePasswordChanged
                        | ExtendedAccountMailKind::PrivateUserPasswordChanged
                )
            })
            .ok_or("missing Password Changed mail")?;
        assert_eq!(sent.to, ADA, "{kind:?}");
        assert_eq!(sent.subject, "Password Changed.", "{kind:?}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_reset_that_cannot_end_the_sessions_changes_nothing,
    one_reset_link_sets_one_password,
    a_first_private_password_does_not_email_password_changed,
);
