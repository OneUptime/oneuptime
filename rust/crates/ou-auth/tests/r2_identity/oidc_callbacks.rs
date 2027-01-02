//! An OIDC callback reads what Node's reads, in Node's order and words
//! (`OIDC.ts`, `GlobalOIDC.ts`, `StatusPageOIDC.ts`, `DashboardOIDC.ts`,
//! `FormOIDC.ts`): the login session its browser brings, then its provider,
//! turned on and set up, then the provider's answer. A login session it has
//! read is taken away, whatever the callback answers.

use crate::common::{App, TestResult, HOST, PROJECT, SECRET};
use crate::oidc_checks::{Es256, Fallible, Provider, DISCOVERY, TOKEN};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use chrono::Utc;
use http::HeaderMap;
use ou_auth::oidc::{build_oidc_state_cookie, OidcScope, OidcStateCookiePayload};
use ou_auth::router::{
    IdentityStore, OidcProviderConfig, PrivateResourceConfig, PrivateResourceKind,
};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const STATUS_PAGE: &str = "6a7b8c9d-0e1f-4a2b-8c3d-4e5f6a7b8c9d";
const DASHBOARD: &str = "7b8c9d0e-1f2a-4b3c-9d4e-5f6a7b8c9d0e";
const FORM: &str = "8c9d0e1f-2a3b-4c4d-8e5f-6a7b8c9d0e1f";
/// A provider no server has.
const NO_PROVIDER: &str = "9d0e1f2a-3b4c-4d5e-9f6a-7b8c9d0e1f2a";

/// The five callbacks an OIDC provider sends a person back to.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Callback {
    Project,
    Global,
    StatusPage,
    Dashboard,
    Form,
}

const CALLBACKS: [Callback; 5] = [
    Callback::Project,
    Callback::Global,
    Callback::StatusPage,
    Callback::Dashboard,
    Callback::Form,
];

impl Callback {
    fn scope(self) -> OidcScope {
        match self {
            Self::Project => OidcScope::Project,
            Self::Global => OidcScope::Global,
            Self::StatusPage => OidcScope::StatusPage,
            Self::Dashboard => OidcScope::Dashboard,
            Self::Form => OidcScope::Form,
        }
    }

    /// Whose providers it signs in through.
    fn owner(self) -> Option<&'static str> {
        match self {
            Self::Project => Some(PROJECT),
            Self::Global => None,
            Self::StatusPage => Some(STATUS_PAGE),
            Self::Dashboard => Some(DASHBOARD),
            Self::Form => Some(FORM),
        }
    }

    /// Where provider `id` sends the person back.
    fn path(self, id: &str) -> String {
        match self {
            Self::Project => format!("/api/identity/oidc-callback/{PROJECT}/{id}"),
            Self::Global => format!("/api/identity/global-oidc-callback/{id}"),
            Self::StatusPage => {
                format!("/api/identity/status-page-oidc-callback/{STATUS_PAGE}/{id}")
            }
            Self::Dashboard => format!("/api/identity/dashboard-oidc-callback/{DASHBOARD}/{id}"),
            Self::Form => format!("/api/identity/form-oidc-callback/{FORM}/{id}"),
        }
    }

    /// The cookie holding a sign-in's login session with provider `id`.
    fn session_cookie(self, id: &str) -> String {
        match self {
            Self::Project => format!("oidc-state-{id}"),
            Self::Global => format!("global-oidc-state-{id}"),
            Self::StatusPage => format!("status-page-oidc-state-{id}"),
            Self::Dashboard => format!("dashboard-oidc-state-{id}"),
            Self::Form => format!("form-oidc-state-{id}"),
        }
    }

    /// What it answers a browser that brings no login session, and one that
    /// brings a login session this server did not make.
    fn session_refusals(self) -> (&'static str, &'static str) {
        match self {
            Self::Dashboard | Self::Form => (
                "OIDC sign-in session expired. Please try signing in again.",
                "OIDC sign-in session is invalid. Please try signing in again.",
            ),
            Self::Project | Self::Global | Self::StatusPage => (
                "OIDC login session expired. Please try signing in again.",
                "OIDC login session is invalid. Please try signing in again.",
            ),
        }
    }

    /// What it answers when its provider is not there, or is turned off.
    fn not_found(self) -> &'static str {
        match self {
            Self::Project | Self::StatusPage => "OIDC Config not found",
            Self::Global => "Global OIDC Config not found",
            Self::Dashboard => "This OpenID Connect provider is not set up for this dashboard, or is turned off. Ask the dashboard's team to check its Single Sign-On settings.",
            Self::Form => "This OpenID Connect provider is not set up for this form, or is turned off. Ask the form's team to check its Single Sign-On settings.",
        }
    }

    /// What it answers when its provider lacks part of its set-up.
    fn incomplete(self) -> &'static str {
        match self {
            Self::Project | Self::StatusPage => "OIDC Config is incomplete",
            Self::Global => "Global OIDC Config is incomplete",
            Self::Dashboard => "This OpenID Connect provider is missing its Discovery URL, Issuer URL, client ID or client secret. Ask the dashboard's team to complete it on the dashboard's Single Sign-On page.",
            Self::Form => "This OpenID Connect provider is missing its Discovery URL, Issuer URL, client ID or client secret. Ask the form's team to complete it on the form's Single Sign-On page.",
        }
    }
}

/// Provider `id` of `owner`, set up with the identity provider at
/// `DISCOVERY`.
pub(crate) fn provider(id: &str, owner: Option<&str>) -> OidcProviderConfig {
    OidcProviderConfig {
        id: id.to_string(),
        owner_id: owner.map(str::to_string),
        name: "IdP".to_string(),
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
    }
}

/// An app whose requests to identity providers `idp` answers, with
/// `STATUS_PAGE`, `DASHBOARD` and `FORM`, which sign people in.
fn app_with(idp: Arc<Provider>) -> Fallible<App> {
    let app = App::with_fetcher(AuthConfig::new(HOST, HttpProtocol::Https, SECRET), idp)?;
    for (kind, resource_id) in [
        (PrivateResourceKind::StatusPage, STATUS_PAGE),
        (PrivateResourceKind::Dashboard, DASHBOARD),
        (PrivateResourceKind::Form, FORM),
    ] {
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: resource_id.to_string(),
            project_id: PROJECT.to_string(),
            require_sign_in: true,
            allow_password_sign_in: true,
            public_url: String::new(),
            name: "Resource".to_string(),
            allow_magic_link_sign_in: false,
        });
    }
    Ok(app)
}

/// The login session a sign-in with `callback`'s provider `id` started,
/// as the cookie its browser brings back, and what the session holds.
fn login_session(
    app: &App,
    callback: Callback,
    id: &str,
    is_mobile: bool,
) -> Fallible<(String, OidcStateCookiePayload)> {
    let session = OidcStateCookiePayload {
        state: "state-1".to_string(),
        nonce: Uuid::new_v4().to_string(),
        code_verifier: "v".repeat(43),
        is_mobile,
        mobile_flow_id: None,
        sign_in_again_requested_at: None,
    };
    let key = &app.state.config.token_signing_key;
    let cookie = build_oidc_state_cookie(
        key,
        callback.scope(),
        id,
        &session,
        HttpProtocol::Https,
        None,
    )?;
    Ok((format!("{}={}", cookie.name, cookie.value), session))
}

/// What `app` answers a `GET` of `uri`, sent with `cookie`.
async fn call(
    app: &App,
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
    let (status, headers, body) = app.send(request.body(Body::empty())?).await?;
    Ok((status, headers, String::from_utf8(body)?))
}

/// The words of a JSON refusal.
fn refusal(body: &str) -> Fallible<String> {
    let answer: Value = serde_json::from_str(body)?;
    Ok(answer["message"].as_str().unwrap_or_default().to_string())
}

/// Whether `headers` take cookie `name` away (`res.clearCookie`).
fn takes_away(headers: &HeaderMap, name: &str) -> bool {
    let removal = format!("{name}=; Path=/; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|value| value.starts_with(&removal))
}

/// The error and its words a deep link to the mobile app carries.
fn told_the_app(status: StatusCode, headers: &HeaderMap) -> Fallible<(String, String)> {
    assert_eq!(status, StatusCode::FOUND);
    let location = headers.get(header::LOCATION).ok_or("no Location")?;
    let link = url::Url::parse(location.to_str()?)?;
    assert_eq!(
        (link.scheme(), link.host_str(), link.path()),
        ("oneuptime", Some("sso-callback"), "")
    );
    let read = |name: &str| {
        link.query_pairs()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.into_owned())
            .unwrap_or_default()
    };
    Ok((read("error"), read("errorDescription")))
}

fn pair(error: &str, words: &str) -> (String, String) {
    (error.to_string(), words.to_string())
}

/// A callback reads the login session first: with none, or one this
/// server did not make, nothing else is read - not even whether the
/// provider is there - and nothing is taken away.
async fn a_callback_reads_its_login_session_before_anything_else() -> TestResult {
    let app = app_with(Arc::new(Provider::default()))?;
    for callback in CALLBACKS {
        let path = callback.path(NO_PROVIDER);
        let (expired, invalid) = callback.session_refusals();
        // Another provider's login session is none of this one's.
        let (others, _) = login_session(&app, callback, &Uuid::new_v4().to_string(), false)?;
        let forged = format!("{}=not-a-session", callback.session_cookie(NO_PROVIDER));
        for (cookie, told) in [
            (None, expired),
            (Some(others), expired),
            (Some(forged), invalid),
        ] {
            let (status, headers, body) = call(&app, &path, cookie.as_deref()).await?;
            let answer = (status, refusal(&body)?);
            assert_eq!(
                answer,
                (StatusCode::BAD_REQUEST, told.to_string()),
                "{path}"
            );
            assert!(headers.get(header::SET_COOKIE).is_none(), "{path}");
        }
    }
    Ok(())
}

/// The login session is found beside a cookie that another app on the same domain set, in any
/// language, and in any of the lines a browser sends its cookies in: the callback goes on to its
/// provider, which is not there.
async fn a_callback_finds_its_login_session_beside_another_apps_cookie() -> TestResult {
    let app = app_with(Arc::new(Provider::default()))?;
    for callback in CALLBACKS {
        let path = callback.path(NO_PROVIDER);
        let (own, _) = login_session(&app, callback, NO_PROVIDER, false)?;
        let other = "greeting=Gr\u{fc}\u{df}e";
        for lines in [
            vec![format!("{other}; {own}")],
            vec![other.to_string(), own],
        ] {
            let mut request = Request::builder().uri(&path).header(header::HOST, HOST);
            for line in &lines {
                request = request.header(header::COOKIE, line.as_bytes());
            }
            let (status, _, body) = app.send(request.body(Body::empty())?).await?;
            let answer = (status, refusal(&String::from_utf8(body)?)?);
            let told = callback.not_found().to_string();
            assert_eq!(answer, (StatusCode::BAD_REQUEST, told), "{path}");
        }
    }
    Ok(())
}

/// With its login session read, a callback looks its provider up - turned
/// on, and its owner's - then holds it to what an exchange needs, before
/// asking the identity provider anything. Each answer takes the login
/// session away.
async fn a_callback_refuses_a_provider_gone_off_or_incomplete_in_nodes_words() -> TestResult {
    let app = app_with(Arc::new(Provider::default()))?;
    let parts: [fn(&mut OidcProviderConfig) -> &mut String; 4] = [
        |provider| &mut provider.discovery_url,
        |provider| &mut provider.issuer_url,
        |provider| &mut provider.client_id,
        |provider| &mut provider.client_secret,
    ];
    for callback in CALLBACKS {
        let owner = callback.owner();
        let mut cases = vec![(NO_PROVIDER.to_string(), callback.not_found())];
        let off = Uuid::new_v4().to_string();
        let mut turned_off = provider(&off, owner);
        turned_off.is_enabled = false;
        app.store.seed_oidc_provider(turned_off);
        cases.push((off, callback.not_found()));
        let anothers = Uuid::new_v4().to_string();
        let other = if owner.is_none() { Some(PROJECT) } else { None };
        app.store.seed_oidc_provider(provider(&anothers, other));
        cases.push((anothers, callback.not_found()));
        for part in parts {
            let id = Uuid::new_v4().to_string();
            let mut incomplete = provider(&id, owner);
            part(&mut incomplete).clear();
            app.store.seed_oidc_provider(incomplete);
            cases.push((id, callback.incomplete()));
        }
        for (id, told) in cases {
            let (cookie, session) = login_session(&app, callback, &id, false)?;
            let uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
            let (status, headers, body) = call(&app, &uri, Some(&cookie)).await?;
            let answer = (status, refusal(&body)?);
            assert_eq!(answer, (StatusCode::BAD_REQUEST, told.to_string()), "{uri}");
            assert!(takes_away(&headers, &callback.session_cookie(&id)), "{uri}");
        }
    }
    Ok(())
}

/// The identity provider answers code `code-1` with an ID token for
/// `session`'s sign-in, naming `email`, whose `email_verified` is
/// `verified`.
fn answer_code(
    idp: &Provider,
    es256: &Es256,
    session: &OidcStateCookiePayload,
    verified: bool,
) -> TestResult {
    let now = Utc::now().timestamp();
    let id_token = es256.sign(&json!({
        "iss": "https://idp.example.com",
        "sub": "ada-1",
        "aud": "client-1",
        "exp": now + 300,
        "iat": now,
        "nonce": session.nonce,
        "email": "ada@example.com",
        "email_verified": verified,
    }))?;
    idp.set(
        TOKEN,
        &json!({ "id_token": id_token, "access_token": "at-1" }),
    )
}

/// An address the provider says it has not verified signs nobody in: a
/// browser is shown the page that says why, and the mobile app is sent the
/// reason (`OidcEmailVerificationGate.refuseUnverifiedAddress`).
async fn an_address_the_provider_has_not_verified_is_told_on_a_page() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    let title = "Your identity provider did not confirm your email address.";
    let message = "OneUptime signs you in with the email address your identity provider sends, once your identity provider says it has verified it. Verify your email address with your identity provider, or ask your administrator to mark it verified there, then sign in again.";
    for callback in [Callback::Project, Callback::Global] {
        let id = Uuid::new_v4().to_string();
        app.store
            .seed_oidc_provider(provider(&id, callback.owner()));
        for is_mobile in [false, true] {
            let (cookie, session) = login_session(&app, callback, &id, is_mobile)?;
            answer_code(&idp, &es256, &session, false)?;
            let uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
            let (status, headers, page) = call(&app, &uri, Some(&cookie)).await?;
            if is_mobile {
                let told = told_the_app(status, &headers)?;
                assert_eq!(told, pair("provider_email_not_verified", message), "{uri}");
            } else {
                assert_eq!(status, StatusCode::OK, "{uri}");
                assert!(page.contains(title) && page.contains(message), "{page}");
            }
            assert!(takes_away(&headers, &callback.session_cookie(&id)), "{uri}");
            assert!(app
                .store
                .find_user_by_email("ada@example.com")
                .await?
                .is_none());
        }
    }
    Ok(())
}

/// A global sign-in the mobile app started ends on the app's deep link
/// wherever it stops before anyone is signed in, in Node's words
/// (`GlobalOIDC.ts`): the app's browser has no page to show a refusal on.
/// It is the app's when the address says `mobile=true`, the browser has the
/// start's intent cookie, or the login session says so.
async fn a_mobile_global_oidc_sign_in_that_stops_goes_back_to_the_app() -> TestResult {
    let app = app_with(Arc::new(Provider::default()))?;
    let callback = Callback::Global;
    let id = Uuid::new_v4().to_string();
    let path = callback.path(&id);
    let intent = format!("sso-mobile-intent-{id}");

    // No login session, or one this server did not make.
    let expired = pair(
        "login_session_expired",
        "Your sign-in session expired. Please try signing in again.",
    );
    let invalid = pair(
        "login_session_invalid",
        "Your sign-in session is no longer valid. Please try signing in again.",
    );
    let forged = format!("{}=not-a-session", callback.session_cookie(&id));
    for (uri, cookie, told) in [
        (format!("{path}?mobile=true"), None, &expired),
        (path.clone(), Some(format!("{intent}=true")), &expired),
        (
            path.clone(),
            Some(format!("{intent}={}", "f".repeat(43))),
            &expired,
        ),
        (
            format!("{path}?mobile=true"),
            Some(forged.clone()),
            &invalid,
        ),
    ] {
        let (status, headers, _) = call(&app, &uri, cookie.as_deref()).await?;
        assert_eq!(&told_the_app(status, &headers)?, told, "{uri} {cookie:?}");
    }
    // An intent of neither kind is the web's.
    let not_the_apps = format!("{intent}={}", "f".repeat(42));
    let (status, _, body) = call(&app, &path, Some(&not_the_apps)).await?;
    let (expired_for_the_web, _) = callback.session_refusals();
    assert_eq!(
        (status, refusal(&body)?),
        (StatusCode::BAD_REQUEST, expired_for_the_web.to_string())
    );

    // The provider declined: the app is told what it said, or that it declined.
    let (cookie, session) = login_session(&app, callback, &id, true)?;
    for (query, told) in [
        (
            "error=access_denied&error_description=Ada+is+not+allowed",
            pair("access_denied", "Ada is not allowed"),
        ),
        (
            "error=access_denied",
            pair(
                "access_denied",
                "Your identity provider declined the sign-in request.",
            ),
        ),
    ] {
        let uri = format!("{path}?{query}&state={}", session.state);
        let (status, headers, _) = call(&app, &uri, Some(&cookie)).await?;
        assert_eq!(told_the_app(status, &headers)?, told, "{uri}");
        // The login session and the intent are read, and taken away.
        assert!(takes_away(&headers, &callback.session_cookie(&id)), "{uri}");
        assert!(takes_away(&headers, &intent), "{uri}");
    }

    // The provider is gone, set up only in part, or the exchange failed.
    let unavailable = pair(
        "provider_unavailable",
        "This SSO provider is no longer available. Please contact your administrator.",
    );
    let uri = format!("{path}?code=code-1&state={}", session.state);
    let (status, headers, _) = call(&app, &uri, Some(&cookie)).await?;
    assert_eq!(told_the_app(status, &headers)?, unavailable);
    let mut incomplete = provider(&id, None);
    incomplete.client_secret.clear();
    app.store.seed_oidc_provider(incomplete);
    let (status, headers, _) = call(&app, &uri, Some(&cookie)).await?;
    let misconfigured = pair(
        "provider_misconfigured",
        "This SSO provider is not fully configured. Please contact your administrator.",
    );
    assert_eq!(told_the_app(status, &headers)?, misconfigured);
    // No identity provider answers at `DISCOVERY` here.
    app.store.seed_oidc_provider(provider(&id, None));
    let (status, headers, _) = call(&app, &uri, Some(&cookie)).await?;
    let failed = pair(
        "token_exchange_failed",
        "We could not complete the exchange with your identity provider. Please try again.",
    );
    assert_eq!(told_the_app(status, &headers)?, failed);
    Ok(())
}

/// A global sign-in on the web that the provider declined is shown the
/// page that says so, in the provider's words where it gave some.
async fn a_declined_global_oidc_sign_in_on_the_web_is_told_on_a_page() -> TestResult {
    let app = app_with(Arc::new(Provider::default()))?;
    let callback = Callback::Global;
    let id = Uuid::new_v4().to_string();
    let (cookie, session) = login_session(&app, callback, &id, false)?;
    for (query, told) in [
        ("error=access_denied&error_description=Ada+is+not+allowed", "Ada is not allowed"),
        (
            "error=access_denied",
            "Your identity provider declined the sign-in request. Please try again or contact your administrator.",
        ),
    ] {
        let uri = format!("{}?{query}&state={}", callback.path(&id), session.state);
        let (status, headers, page) = call(&app, &uri, Some(&cookie)).await?;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert!(page.contains("Sign in was declined.") && page.contains(told), "{page}");
        assert!(takes_away(&headers, &callback.session_cookie(&id)), "{uri}");
    }
    Ok(())
}

/// A provider that cannot be reached when the person comes back - it is down, its name does
/// not resolve, or what it answers is no discovery document - is told as any exchange that
/// failed: Node's sentence, with a 400, never a 500 carrying the error's own words (#14078). The
/// login session is taken away, and nobody is signed in.
async fn a_provider_that_cannot_be_reached_at_the_callback_is_told_as_a_failed_exchange(
) -> TestResult {
    let failed = "OIDC token exchange or validation failed. Please contact your administrator.";
    let down = Arc::new(Provider::default());
    let garbled = Arc::new(Provider::default());
    garbled.set(DISCOVERY, &"<html>502 Bad Gateway</html>")?;
    for idp in [down, garbled] {
        let app = app_with(idp)?;
        for callback in CALLBACKS {
            let id = Uuid::new_v4().to_string();
            app.store
                .seed_oidc_provider(provider(&id, callback.owner()));
            let (cookie, session) = login_session(&app, callback, &id, false)?;
            let uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
            let (status, headers, body) = call(&app, &uri, Some(&cookie)).await?;
            let answer = (status, refusal(&body)?);
            assert_eq!(
                answer,
                (StatusCode::BAD_REQUEST, failed.to_string()),
                "{uri}"
            );
            assert!(takes_away(&headers, &callback.session_cookie(&id)), "{uri}");
            assert!(app
                .store
                .find_user_by_email("ada@example.com")
                .await?
                .is_none());
        }
    }
    Ok(())
}

/// Private-resource OIDC callbacks (status page, dashboard, form) refuse
/// unverified (`email_verified: false`) and non-boolean `email_verified`
/// claims before looking up or auto-provisioning a private user or issuing a
/// login code, while accepting `email_verified: true`.
async fn private_oidc_refuses_unverified_and_unreadable_email_claims() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    let title = "Your identity provider did not confirm your email address.";
    let message = "OneUptime signs you in with the email address your identity provider sends, once your identity provider says it has verified it. Verify your email address with your identity provider, or ask your administrator to mark it verified there, then sign in again.";

    for (callback, kind, resource_id) in [
        (
            Callback::StatusPage,
            PrivateResourceKind::StatusPage,
            STATUS_PAGE,
        ),
        (
            Callback::Dashboard,
            PrivateResourceKind::Dashboard,
            DASHBOARD,
        ),
        (Callback::Form, PrivateResourceKind::Form, FORM),
    ] {
        let id = Uuid::new_v4().to_string();
        app.store
            .seed_oidc_provider(provider(&id, callback.owner()));
        let now = Utc::now().timestamp();

        for (label, claim_val, email) in [
            ("false", json!(false), "unverified-priv@example.com"),
            ("false_string", json!("false"), "false-str-priv@example.com"),
            ("unreadable", json!("yes"), "unreadable-priv@example.com"),
        ] {
            let (cookie, session) = login_session(&app, callback, &id, false)?;
            let id_token = es256.sign(&json!({
                "iss": "https://idp.example.com",
                "sub": format!("sub-{label}"),
                "aud": "client-1",
                "exp": now + 300,
                "iat": now,
                "nonce": session.nonce,
                "email": email,
                "email_verified": claim_val,
            }))?;
            idp.set(
                TOKEN,
                &json!({ "id_token": id_token, "access_token": "at-1" }),
            )?;
            let uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
            let (status, headers, page) = call(&app, &uri, Some(&cookie)).await?;
            assert_eq!(status, StatusCode::OK, "{kind:?} {label}");
            assert!(
                page.contains(title) && page.contains(message),
                "{kind:?} {label}: {page}"
            );
            assert!(
                headers.get(header::LOCATION).is_none(),
                "{kind:?} {label} must not redirect with loginCode"
            );
            assert!(
                takes_away(&headers, &callback.session_cookie(&id)),
                "{kind:?} {label}"
            );
            assert!(
                app.store
                    .find_private_user_by_email(kind, resource_id, email)
                    .await?
                    .is_none(),
                "{kind:?} {label} must not auto-provision private user"
            );
        }

        // Verified email succeeds and redirects with loginCode.
        let (cookie, session) = login_session(&app, callback, &id, false)?;
        answer_code(&idp, &es256, &session, true)?;
        let uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
        let (status, headers, _) = call(&app, &uri, Some(&cookie)).await?;
        assert_eq!(status, StatusCode::FOUND, "{kind:?} verified");
        let loc = headers
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default();
        assert!(loc.contains("loginCode="), "{kind:?} verified: {loc}");
    }
    Ok(())
}

/// RFC 9207: OIDC callbacks validate the authorization-response `iss` query
/// parameter against the discovered issuer (refusing mismatched `iss` always,
/// and refusing missing `iss` when `authorization_response_iss_parameter_supported`
/// is `true`, while allowing missing `iss` when absent or `false`).
async fn oidc_callback_enforces_rfc_9207_iss_parameter() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = app_with(idp.clone())?;
    let id = Uuid::new_v4().to_string();
    let callback = Callback::StatusPage;
    app.store
        .seed_oidc_provider(provider(&id, callback.owner()));

    let set_discovery = |iss_supported: Option<bool>| -> TestResult {
        let mut doc = json!({
            "issuer": "https://idp.example.com",
            "authorization_endpoint": "https://idp.example.com/authorize",
            "token_endpoint": TOKEN,
            "jwks_uri": "https://idp.example.com/jwks",
            "id_token_signing_alg_values_supported": ["ES256"],
        });
        if let Some(flag) = iss_supported {
            doc["authorization_response_iss_parameter_supported"] = json!(flag);
        }
        idp.set(DISCOVERY, &doc)
    };

    // 1. authorization_response_iss_parameter_supported = true:
    //    - missing iss -> refused
    //    - mismatched iss -> refused
    //    - matching iss -> succeeds (302)
    set_discovery(Some(true))?;
    let (cookie, session) = login_session(&app, callback, &id, false)?;
    answer_code(&idp, &es256, &session, true)?;
    let missing_uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
    let (status, _, _) = call(&app, &missing_uri, Some(&cookie)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "missing iss when required");

    let (cookie, session) = login_session(&app, callback, &id, false)?;
    answer_code(&idp, &es256, &session, true)?;
    let bad_uri = format!(
        "{}?code=code-1&state={}&iss=https%3A%2F%2Fevil.example.com",
        callback.path(&id),
        session.state
    );
    let (status, _, _) = call(&app, &bad_uri, Some(&cookie)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "mismatched iss");

    let (cookie, session) = login_session(&app, callback, &id, false)?;
    answer_code(&idp, &es256, &session, true)?;
    let ok_uri = format!(
        "{}?code=code-1&state={}&iss=https%3A%2F%2Fidp.example.com",
        callback.path(&id),
        session.state
    );
    let (status, _, _) = call(&app, &ok_uri, Some(&cookie)).await?;
    assert_eq!(status, StatusCode::FOUND, "matching iss");

    // 2. authorization_response_iss_parameter_supported = false or absent:
    //    - missing iss -> succeeds
    //    - mismatched iss -> still refused!
    for flag in [Some(false), None] {
        set_discovery(flag)?;
        let (cookie, session) = login_session(&app, callback, &id, false)?;
        answer_code(&idp, &es256, &session, true)?;
        let missing_uri = format!("{}?code=code-1&state={}", callback.path(&id), session.state);
        let (status, _, _) = call(&app, &missing_uri, Some(&cookie)).await?;
        assert_eq!(status, StatusCode::FOUND, "missing iss when {flag:?}");

        let (cookie, session) = login_session(&app, callback, &id, false)?;
        answer_code(&idp, &es256, &session, true)?;
        let bad_uri = format!(
            "{}?code=code-1&state={}&iss=https%3A%2F%2Fevil.example.com",
            callback.path(&id),
            session.state
        );
        let (status, _, _) = call(&app, &bad_uri, Some(&cookie)).await?;
        assert_eq!(
            status,
            StatusCode::BAD_REQUEST,
            "mismatched iss when {flag:?}"
        );
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_callback_reads_its_login_session_before_anything_else,
    a_callback_finds_its_login_session_beside_another_apps_cookie,
    a_callback_refuses_a_provider_gone_off_or_incomplete_in_nodes_words,
    an_address_the_provider_has_not_verified_is_told_on_a_page,
    private_oidc_refuses_unverified_and_unreadable_email_claims,
    oidc_callback_enforces_rfc_9207_iss_parameter,
    a_mobile_global_oidc_sign_in_that_stops_goes_back_to_the_app,
    a_declined_global_oidc_sign_in_on_the_web_is_told_on_a_page,
    a_provider_that_cannot_be_reached_at_the_callback_is_told_as_a_failed_exchange,
);
