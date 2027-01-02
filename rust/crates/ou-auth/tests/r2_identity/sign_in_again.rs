//! Sign In Again (#10217): the Dashboard opens a provider's sign-in with
//! `?reauthenticate=true` (`REAUTHENTICATE_QUERY_PARAM`), and the provider
//! is asked to have the person sign in afresh - never in a sign-in the
//! mobile app started, which has no prompt to show. What the provider's
//! answer proves is kept with the session the sign-in makes.

use crate::common::{
    query_value, saml_provider, sends_email, user, App, Idp, TestResult, HOST, PROJECT, SECRET,
    TEAM,
};
use crate::oidc_checks::{finish_on_page, start, Es256, Fallible, Provider, Started, TOKEN};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use flate2::read::DeflateDecoder;
use ou_auth::oidc::{
    build_oidc_state_cookie, GoogleSignInConfig, MicrosoftSignInConfig, OidcScope,
    OidcStateCookiePayload,
};
use ou_auth::passkeys::FailingChallengeStore;
use ou_auth::reauthentication::reauthentication_confirmed_key;
use ou_auth::request_origin::{
    create_saml_sign_in_again_request_id, read_saml_sign_in_again_request_id,
    SAML_SIGN_IN_AGAIN_REQUEST_PREFIX,
};
use ou_auth::router::{IdentityStore, OidcProviderConfig, SamlProviderConfig};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::{AuthConfig, HttpProtocol};
use ou_testkit::CapturedLog;
use serde_json::{json, Value};
use std::future::Future;
use std::io::Read;
use std::sync::Arc;

const SAML_PROVIDER: &str = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const OIDC_PROVIDER: &str = "8b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e";
/// The server's own provider, of either kind.
const GLOBAL_PROVIDER: &str = "9c3d4e5f-6a7b-4c8d-8e9f-1a2b3c4d5e6f";

/// What a sign-in that Sign In Again started keeps with the session it makes.
#[derive(Clone, Copy, Debug)]
enum Kept {
    /// That it confirmed it's its person.
    Confirmed,
    /// Why it did not: as the page knows the reason, and as the log gives it.
    Refused(&'static str, &'static str),
    /// Nothing, as any other sign-in.
    Nothing,
}

const NO_TIME: Kept = Kept::Refused("NoSignInTime", "did not say when they signed in");
const REUSED: Kept = Kept::Refused("ReusedSession", "with a session it already had");

/// How many minutes from now a provider says it signed its person in, if it says, and what that
/// proves to a Sign In Again that has just sent them there.
const SIGNED_IN: [(Option<i64>, Kept); 4] = [
    (Some(0), Kept::Confirmed),
    (None, NO_TIME),
    (Some(5), NO_TIME),
    (Some(-60), REUSED),
];

/// Where `app` sends the browser that opens `path`.
async fn location(app: &App, path: &str) -> Result<String, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(request).await?;
    assert!(status.is_redirection(), "{path}: {status}");
    let location = headers.get(header::LOCATION).ok_or("no Location")?;
    Ok(location.to_str()?.to_string())
}

/// Signs `ada@example.com` in with `sign_in`, and holds what her session keeps of the Sign In
/// Again that sent her there to `kept`, and what the log says to it too: it names `provider`,
/// and never the person.
async fn assert_kept(
    app: &App,
    provider: &str,
    kept: Kept,
    sign_in: impl Future<Output = Fallible<StatusCode>>,
) -> TestResult {
    let log = CapturedLog::default();
    let listening = log.listen();
    let status = sign_in.await?;
    drop(listening);
    assert_eq!(status, StatusCode::FOUND, "{provider}: {kept:?}");
    let ada = app.account("ada@example.com").await?;
    let sessions = app.store.list_user_sessions(&ada.id).await?;
    let newest = sessions.iter().max_by_key(|session| session.created_at);
    let info = newest
        .and_then(|session| session.additional_info.as_ref())
        .ok_or("no session")?;
    let again = info.get("signInAgain");
    let mut lines = log.lines();
    lines.retain(|line| line.contains("A Sign In Again through"));
    let Kept::Refused(reason, why) = kept else {
        let confirmed = again.and_then(|again| again["reauthenticatedAt"].as_str());
        let is_confirmed = matches!(kept, Kept::Confirmed);
        assert_eq!(
            (confirmed.is_some(), again.is_some()),
            (is_confirmed, is_confirmed),
            "{provider}: {info}"
        );
        assert_eq!(lines, Vec::<String>::new());
        return Ok(());
    };
    assert_eq!(again, Some(&json!({ "refusal": reason })), "{provider}");
    let [line] = lines.as_slice() else {
        return Err(format!("{provider}: {lines:?}").into());
    };
    let named = format!("WARN A Sign In Again through {provider} ");
    assert!(line.starts_with(&named) && line.contains(why), "{line}");
    assert!(
        !line.contains("ada@example.com") && !line.contains(&ada.id),
        "{line}"
    );
    Ok(())
}

/// The AuthnRequest a SAML redirect carries: deflated, then base64.
fn authn_request(location: &str) -> Result<String, Box<dyn std::error::Error>> {
    let deflated = STANDARD.decode(query_value(location, "SAMLRequest")?)?;
    let mut xml = String::new();
    DeflateDecoder::new(&deflated[..]).read_to_string(&mut xml)?;
    Ok(xml)
}

/// The ID of the AuthnRequest `request`.
fn request_id(request: &str) -> Result<&str, Box<dyn std::error::Error>> {
    let (_, from_id) = request
        .split_once("ID=\"")
        .ok_or("missing AuthnRequest ID")?;
    let (id, _) = from_id.split_once('"').ok_or("unterminated ID")?;
    Ok(id)
}

/// `PROJECT`'s OpenID Connect provider, adding newcomers to `TEAM`.
fn oidc_provider() -> OidcProviderConfig {
    OidcProviderConfig {
        id: OIDC_PROVIDER.to_string(),
        owner_id: Some(PROJECT.to_string()),
        name: "Project OIDC".to_string(),
        description: String::new(),
        is_enabled: true,
        discovery_url: "https://idp.example.com/.well-known/openid-configuration".to_string(),
        issuer_url: "https://idp.example.com".to_string(),
        authorization_endpoint: "https://idp.example.com/authorize".to_string(),
        client_id: "client-1".to_string(),
        client_secret: "client-secret".to_string(),
        scopes: "openid email".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![TEAM.to_string()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
        sign_out_of_identity_provider: false,
    }
}

/// `ProviderSignIn`: Google is asked for when the person signed in, and
/// Microsoft to have them sign in.
async fn google_and_microsoft_are_asked_to_sign_the_person_in_afresh() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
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
    let app = App::with_config(config)?;
    let auth_time = r#"{"id_token":{"auth_time":{"essential":true}}}"#;

    let google = "/api/identity/google/sign-in";
    let again = location(&app, &format!("{google}?reauthenticate=true")).await?;
    assert_eq!(query_value(&again, "claims")?, auth_time);
    // A name the Dashboard does not send asks for nothing.
    let other = location(&app, &format!("{google}?signInAgain=true")).await?;
    assert!(query_value(&other, "claims").is_err(), "{other}");

    let microsoft = "/api/identity/microsoft/sign-in";
    let again = location(&app, &format!("{microsoft}?reauthenticate=true")).await?;
    assert_eq!(query_value(&again, "prompt")?, "login");
    let other = location(&app, &format!("{microsoft}?signInAgain=true")).await?;
    assert_eq!(query_value(&other, "prompt")?, "select_account");
    Ok(())
}

/// `SSO.ts`: the AuthnRequest forces a fresh sign-in.
async fn a_saml_provider_is_asked_to_force_a_fresh_sign_in() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.store
        .seed_saml_provider(saml_provider(SAML_PROVIDER, &idp, &[]));
    let start = format!("/api/identity/sso/{PROJECT}/{SAML_PROVIDER}");

    let again = location(&app, &format!("{start}?reauthenticate=true")).await?;
    let request = authn_request(&again)?;
    assert!(request.contains(r#"ForceAuthn="true""#), "{request}");
    // `#13891`: SignInAgain SAML AuthnRequest carries a signed request ID.
    let req_id = request_id(&request)?;
    assert!(
        req_id.starts_with(SAML_SIGN_IN_AGAIN_REQUEST_PREFIX),
        "{req_id}"
    );
    let key = &app.state.config.token_signing_key;
    assert!(
        read_saml_sign_in_again_request_id(key, SAML_PROVIDER, req_id, Utc::now()).is_some(),
        "signed request ID should verify"
    );
    // An answer through another provider of the server names no request of this one.
    assert!(read_saml_sign_in_again_request_id(
        key,
        "5e000000-0000-4000-8000-0000000000ee",
        req_id,
        Utc::now()
    )
    .is_none());
    for plain in ["", "?signInAgain=true", "?reauthenticate=true&mobile=true"] {
        let request = authn_request(&location(&app, &format!("{start}{plain}")).await?)?;
        assert!(
            request.contains(r#"ForceAuthn="false""#),
            "{plain}: {request}"
        );
    }
    Ok(())
}

/// `OIDC.ts`: the provider is asked to sign the person in, however long ago
/// they last did.
async fn an_oidc_provider_is_asked_to_sign_the_person_in_afresh() -> TestResult {
    let app = App::new()?;
    app.store.seed_oidc_provider(oidc_provider());
    let start = format!("/api/identity/oidc/{PROJECT}/{OIDC_PROVIDER}");

    let again = location(&app, &format!("{start}?reauthenticate=true")).await?;
    assert_eq!(query_value(&again, "prompt")?, "login");
    assert_eq!(query_value(&again, "max_age")?, "0");
    for plain in ["", "?signInAgain=true", "?reauthenticate=true&mobile=true"] {
        let sent = location(&app, &format!("{start}{plain}")).await?;
        assert!(query_value(&sent, "prompt").is_err(), "{plain}: {sent}");
    }
    Ok(())
}

/// `OIDC.ts`, `GlobalOIDC.ts`: a session keeps what its provider's `auth_time` proves to the Sign
/// In Again that sent the person there. One that sent them longer ago than a confirmation lasts is
/// a sign-in like any other.
async fn an_oidc_sign_in_again_keeps_why_it_confirmed_nothing() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let app = App::with_fetcher(config, idp.clone())?;
    app.knows("ada@example.com").await?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    app.store.seed_oidc_provider(oidc_provider());
    app.store.seed_oidc_provider(OidcProviderConfig {
        id: GLOBAL_PROVIDER.to_string(),
        owner_id: None,
        ..oidc_provider()
    });
    let finish =
        async |callback: &str, started: Started, minutes: Option<i64>| -> Fallible<StatusCode> {
            let now = Utc::now();
            let mut claims = json!({
                "iss": "https://idp.example.com",
                "sub": "ada-1",
                "aud": "client-1",
                "exp": now.timestamp() + 300,
                "iat": now.timestamp(),
                "nonce": started.nonce,
                "email": "ada@example.com",
                "email_verified": true,
            });
            if let Some(minutes) = minutes {
                claims["auth_time"] = json!((now + Duration::minutes(minutes)).timestamp());
            }
            let id_token = es256.sign(&claims)?;
            idp.set(
                TOKEN,
                &json!({ "id_token": id_token, "access_token": "at-1" }),
            )?;
            let (status, _, _) = finish_on_page(&app, callback, &started).await?;
            Ok(status)
        };
    let of_the_project = format!("{PROJECT}/{OIDC_PROVIDER}");
    for (scope, begins, returns, path, id, kind) in [
        (
            OidcScope::Project,
            "oidc",
            "oidc-callback",
            of_the_project.as_str(),
            OIDC_PROVIDER,
            "project OpenID Connect provider",
        ),
        (
            OidcScope::Global,
            "global-oidc",
            "global-oidc-callback",
            GLOBAL_PROVIDER,
            GLOBAL_PROVIDER,
            "Global OpenID Connect provider",
        ),
    ] {
        let begin = format!("/api/identity/{begins}/{path}?reauthenticate=true");
        let callback = format!("/api/identity/{returns}/{path}");
        let provider = format!("{kind} {id}");
        for (minutes, kept) in SIGNED_IN {
            let started = start(&app, &begin).await?;
            assert_kept(&app, &provider, kept, finish(&callback, started, minutes)).await?;
        }
        let sent_long_ago = OidcStateCookiePayload {
            state: "state-1".to_string(),
            nonce: "nonce-1".to_string(),
            code_verifier: "v".repeat(43),
            is_mobile: false,
            mobile_flow_id: None,
            sign_in_again_requested_at: Some(
                (Utc::now() - Duration::minutes(11)).timestamp_millis(),
            ),
        };
        let key = &app.state.config.token_signing_key;
        let cookie =
            build_oidc_state_cookie(key, scope, id, &sent_long_ago, HttpProtocol::Https, None)?;
        let started = Started {
            cookie: format!("{}={}", cookie.name, cookie.value),
            state: sent_long_ago.state,
            nonce: sent_long_ago.nonce,
        };
        let signed_in = finish(&callback, started, Some(0));
        assert_kept(&app, &provider, Kept::Nothing, signed_in).await?;
    }
    Ok(())
}

/// `SSO.ts`, `GlobalSSO.ts`: the same of a SAML provider's `AuthnInstant`, for the request its
/// answer names.
async fn a_saml_sign_in_again_keeps_why_it_confirmed_nothing() -> TestResult {
    let app = App::new()?;
    app.knows("ada@example.com").await?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let of_the_project = saml_provider(SAML_PROVIDER, &idp, &[TEAM]);
    app.store.seed_saml_provider(SamlProviderConfig {
        id: GLOBAL_PROVIDER.to_string(),
        owner_id: None,
        default_team_ids: vec![],
        ..of_the_project.clone()
    });
    app.store.seed_saml_provider(of_the_project);
    let https = HttpProtocol::Https;
    let finish = async |sp: &SamlServiceProvider,
                        returns: &str,
                        id: &str,
                        minutes: Option<i64>|
           -> Fallible<StatusCode> {
        let signed_in_at = minutes.map(|minutes| Utc::now() + Duration::minutes(minutes));
        let answer = STANDARD.encode(idp.answer(sp, "ada@example.com", id, signed_in_at)?);
        let (status, _, _) = app.post_form(returns, &[("SAMLResponse", &answer)]).await?;
        Ok(status)
    };
    for (sp, begins, returns, id, kind) in [
        (
            SamlServiceProvider::for_project_sso(https, HOST, PROJECT, SAML_PROVIDER),
            format!("/api/identity/sso/{PROJECT}/{SAML_PROVIDER}"),
            format!("/api/identity/idp-login/{PROJECT}/{SAML_PROVIDER}"),
            SAML_PROVIDER,
            "project SSO",
        ),
        (
            SamlServiceProvider::for_global_sso(https, HOST, GLOBAL_PROVIDER),
            format!("/api/identity/global-sso/{GLOBAL_PROVIDER}"),
            format!("/api/identity/global-idp-login/{GLOBAL_PROVIDER}"),
            GLOBAL_PROVIDER,
            "Global SSO",
        ),
    ] {
        let provider = format!("{kind} {id}");
        for (minutes, kept) in SIGNED_IN {
            let sent = location(&app, &format!("{begins}?reauthenticate=true")).await?;
            let request = authn_request(&sent)?;
            let signed_in = finish(&sp, &returns, request_id(&request)?, minutes);
            assert_kept(&app, &provider, kept, signed_in).await?;
        }
        let key = &app.state.config.token_signing_key;
        let sent_long_ago =
            create_saml_sign_in_again_request_id(key, id, Utc::now() - Duration::minutes(11));
        let signed_in = finish(&sp, &returns, &sent_long_ago, Some(0));
        assert_kept(&app, &provider, Kept::Nothing, signed_in).await?;
    }
    Ok(())
}

/// `#13891`: `/api/user-webauthn/*` checks the shared Valkey/ChallengeStore
/// confirmation key `reauthentication:confirmed:<sessionId>` (within 10 min)
/// and fails closed with 503 if the confirmation store is unavailable.
async fn webauthn_registration_checks_valkey_reauthentication_and_fails_closed() -> TestResult {
    let app = App::new()?;
    app.store
        .upsert_user(user("ada@example.com", "Ada-Very-Strong-Password-1!")?)
        .await?;

    let (st, hdrs, ans) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "ada@example.com", "password": "Ada-Very-Strong-Password-1!" } }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{ans}");
    let cookies = hdrs
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|c| c.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let ada = app.account("ada@example.com").await?;
    let sessions = app.store.list_user_sessions(&ada.id).await?;
    assert_eq!(sessions.len(), 1);
    let session_id = sessions[0].id.clone();

    // As the page that confirmed it's them writes it (`ou_domain_core::reauthentication`).
    async fn confirm_session(
        app: &App,
        session_id: &str,
        user_id: &str,
        confirmed_at: i64,
    ) -> TestResult {
        let kept = json!({ "userId": user_id, "confirmedAt": confirmed_at }).to_string();
        let key = reauthentication_confirmed_key(session_id);
        let ten_minutes = std::time::Duration::from_secs(600);
        Ok(app.state.challenges.set(&key, kept, ten_minutes).await?)
    }
    async fn ask_options(
        app: &App,
        cookies: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/api/user-webauthn/generate-registration-options")
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, cookies)
            .body(Body::from(json!({ "isPasskey": true }).to_string()))?;
        let (st, _, bytes) = app.send(req).await?;
        let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((st, val))
    }

    // 1. Without confirmation -> 400 Bad Request with reauthentication refusalCode.
    let (st, body) = ask_options(&app, &cookies).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");
    assert_eq!(body["reauthenticationPurpose"], "OwnSignIn");

    // 2. Expired confirmation (>10 minutes ago) -> 400 Bad Request with refusalCode.
    let expired_ms = Utc::now().timestamp_millis() - (11 * 60 * 1000);
    confirm_session(&app, &session_id, &ada.id, expired_ms).await?;
    let (st, body) = ask_options(&app, &cookies).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");
    assert_eq!(body["reauthenticationPurpose"], "OwnSignIn");

    // 3. Confirmation for a different user -> 400 Bad Request with refusalCode.
    confirm_session(
        &app,
        &session_id,
        "other-user-id",
        Utc::now().timestamp_millis(),
    )
    .await?;
    let (st, body) = ask_options(&app, &cookies).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");
    assert_eq!(body["reauthenticationPurpose"], "OwnSignIn");

    // 4. Fresh confirmation in Valkey/ChallengeStore -> 200 OK with options!
    confirm_session(&app, &session_id, &ada.id, Utc::now().timestamp_millis()).await?;
    let (st, ans) = ask_options(&app, &cookies).await?;
    assert_eq!(st, StatusCode::OK, "{ans}");
    assert!(ans["options"]["challenge"].is_string());

    // 5. Unreachable confirmation store -> 503 Service Unavailable (fail closed).
    let failing_app = App::with_challenges(
        AuthConfig::new(HOST, HttpProtocol::Https, SECRET),
        Arc::new(FailingChallengeStore),
    )?;
    failing_app
        .store
        .upsert_user(user("ada-fail@example.com", "Ada-Very-Strong-Password-1!")?)
        .await?;
    let (st, hdrs, _) = failing_app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "ada-fail@example.com", "password": "Ada-Very-Strong-Password-1!" } }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let fail_cookies = hdrs
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|c| c.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let (st, _) = ask_options(&failing_app, &fail_cookies).await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
    Ok(())
}

/// Regression test for `#21691`: a passwordless account (`isPasswordGenerated: true`, no passkey)
/// signed in via `SignInLink` or reauthenticated via `Google` (`signInAgain.reauthenticatedAt`)
/// can register a passkey/security key on `/api/user-webauthn/generate-registration-options`
/// without a Valkey confirmation entry, while an expired session (>10 min) or an account with its
/// own password is still refused.
async fn passwordless_sign_in_link_and_google_reauth_can_register_webauthn() -> TestResult {
    let app = App::new()?;
    sends_email(&app);
    let mut magic_user = user("magic-only@example.com", "Generated-Random-Password-1!")?;
    magic_user.is_password_generated = true;
    let uid = magic_user.id.clone();
    app.store.upsert_user(magic_user).await?;

    let (st, _, send_ans) = app
        .post(
            "/api/identity/send-magic-link",
            json!({ "data": { "email": "magic-only@example.com" } }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{send_ans}");
    let sent = app.outbox().await?;
    let link = sent
        .last()
        .and_then(|mail| mail.link.as_deref())
        .ok_or("missing magic link email")?;
    let token = link
        .rsplit('/')
        .next()
        .ok_or("missing magic link token segment")?
        .to_string();

    let (st, hdrs, ans) = app
        .post(
            "/api/identity/login-with-magic-link",
            json!({ "data": { "magicLinkToken": token } }),
        )
        .await?;
    assert_eq!(st, StatusCode::OK, "{ans}");
    let cookies = hdrs
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|c| c.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");

    let ask_options_cookie = |cookies: &str| {
        let app = &app;
        let cookies = cookies.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/api/user-webauthn/generate-registration-options")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, cookies)
                .body(Body::from(json!({ "isPasskey": true }).to_string()))?;
            let (st, _, bytes) = app.send(req).await?;
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((st, val))
        }
    };
    let ask_options_bearer = |bearer: &str| {
        let app = &app;
        let auth = format!("Bearer {bearer}");
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/api/user-webauthn/generate-registration-options")
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::AUTHORIZATION, auth)
                .body(Body::from(json!({ "isPasskey": true }).to_string()))?;
            let (st, _, bytes) = app.send(req).await?;
            let val: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
            Ok::<(StatusCode, Value), Box<dyn std::error::Error>>((st, val))
        }
    };

    // 1. Fresh SignInLink session for passwordless user -> 200 OK without Valkey entry.
    let (st, body) = ask_options_cookie(&cookies).await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body["options"]["challenge"].is_string());

    // 2. Once the SignInLink session is older than 10 minutes -> 400 reauthentication_required.
    let sessions = app.store.list_user_sessions(&uid).await?;
    assert_eq!(sessions.len(), 1);
    let session_id = sessions[0].id.clone();
    let old = Utc::now() - Duration::minutes(11);
    app.store.set_session_times(
        &session_id,
        ou_auth::store::SessionTimes {
            signed_in_at: old,
            last_active_at: Utc::now(),
            refresh_token_expires_at: Utc::now() + Duration::days(30),
        },
    );
    let (st, body) = ask_options_cookie(&cookies).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");

    // 3. A Google session with fresh `signInAgain.reauthenticatedAt` -> 200 OK without Valkey.
    let mut google_sign_in = ou_auth::request_origin::SessionSignIn::simple(
        ou_auth::request_origin::SignInMethod::Google,
    );
    google_sign_in.sign_in_again = Some(ou_auth::request_origin::SessionSignInAgain::Confirmed {
        reauthenticated_at: Utc::now(),
    });
    let google_sess = app
        .store
        .create_session_with_options(ou_auth::store::CreateSessionInput {
            user_id: uid.clone(),
            is_global_login: true,
            user_agent: None,
            ip_address: None,
            device: ou_auth::request_origin::RequestDeviceInfo::default(),
            sign_in: Some(google_sign_in),
            origin: None,
            password_read: None,
        })
        .await?;
    let google_jwt = ou_auth::crypto_tokens::JsonWebToken::sign_user_login_token(
        &app.state.config.token_signing_key,
        &ou_auth::crypto_tokens::UserSessionClaims {
            user_id: uid.clone(),
            email: "magic-only@example.com".to_string(),
            name: "Ada".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: google_sess.id.clone(),
            signed_in_at: None,
            last_active_at: None,
        },
        900,
        None,
    )?;
    let (st, body) = ask_options_bearer(&google_jwt).await?;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert!(body["options"]["challenge"].is_string());

    // 4. Giving the account its own password (is_password_generated = false) ends signInAgain
    //    bypass so Valkey confirmation is required again.
    let mut updated = app.account("magic-only@example.com").await?;
    updated.is_password_generated = false;
    app.store.upsert_user(updated).await?;
    let (st, body) = ask_options_bearer(&google_jwt).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");
    Ok(())
}

ou_auth::twin_tests!(
    google_and_microsoft_are_asked_to_sign_the_person_in_afresh,
    a_saml_provider_is_asked_to_force_a_fresh_sign_in,
    an_oidc_provider_is_asked_to_sign_the_person_in_afresh,
    an_oidc_sign_in_again_keeps_why_it_confirmed_nothing,
    a_saml_sign_in_again_keeps_why_it_confirmed_nothing,
    webauthn_registration_checks_valkey_reauthentication_and_fails_closed,
    passwordless_sign_in_link_and_google_reauth_can_register_webauthn,
);
