//! Sign In Again (#10217): the Dashboard opens a provider's sign-in with
//! `?reauthenticate=true` (`REAUTHENTICATE_QUERY_PARAM`), and the provider
//! is asked to have the person sign in afresh - never in a sign-in the
//! mobile app started, which has no prompt to show.

use crate::common::{
    query_value, saml_provider, user, App, Idp, TestResult, HOST, PROJECT, SECRET,
};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use flate2::read::DeflateDecoder;
use ou_auth::oidc::{GoogleSignInConfig, MicrosoftSignInConfig};
use ou_auth::passkeys::FailingChallengeStore;
use ou_auth::reauthentication::record_reauthentication_confirmation;
use ou_auth::request_origin::{
    read_saml_sign_in_again_request_id, SAML_SIGN_IN_AGAIN_REQUEST_PREFIX,
};
use ou_auth::router::{IdentityStore, OidcProviderConfig};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};
use std::io::Read;
use std::sync::Arc;

const SAML_PROVIDER: &str = "7a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
const OIDC_PROVIDER: &str = "8b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e";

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

/// The AuthnRequest a SAML redirect carries: deflated, then base64.
fn authn_request(location: &str) -> Result<String, Box<dyn std::error::Error>> {
    let deflated = STANDARD.decode(query_value(location, "SAMLRequest")?)?;
    let mut xml = String::new();
    DeflateDecoder::new(&deflated[..]).read_to_string(&mut xml)?;
    Ok(xml)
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
    let id_start = request.find("ID=\"").ok_or("missing AuthnRequest ID")? + 4;
    let id_end = request[id_start..].find('"').ok_or("unterminated ID")?;
    let req_id = &request[id_start..id_start + id_end];
    assert!(
        req_id.starts_with(SAML_SIGN_IN_AGAIN_REQUEST_PREFIX),
        "{req_id}"
    );
    let key = &app.state.config.token_signing_key;
    assert!(
        read_saml_sign_in_again_request_id(key, SAML_PROVIDER, req_id).is_some(),
        "signed request ID should verify"
    );
    // An answer through another provider of the server names no request of this one.
    assert!(read_saml_sign_in_again_request_id(
        key,
        "5e000000-0000-4000-8000-0000000000ee",
        req_id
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
    app.store.seed_oidc_provider(OidcProviderConfig {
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
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
        sign_out_of_identity_provider: false,
    });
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
    record_reauthentication_confirmation(
        app.state.challenges.as_ref(),
        &session_id,
        &ada.id,
        expired_ms,
    )
    .await?;
    let (st, body) = ask_options(&app, &cookies).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["refusalCode"], "reauthentication_required");
    assert_eq!(body["reauthenticationPurpose"], "OwnSignIn");

    // 3. Confirmation for a different user -> 400 Bad Request with refusalCode.
    record_reauthentication_confirmation(
        app.state.challenges.as_ref(),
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
    record_reauthentication_confirmation(
        app.state.challenges.as_ref(),
        &session_id,
        &ada.id,
        Utc::now().timestamp_millis(),
    )
    .await?;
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

ou_auth::twin_tests!(
    google_and_microsoft_are_asked_to_sign_the_person_in_afresh,
    a_saml_provider_is_asked_to_force_a_fresh_sign_in,
    an_oidc_provider_is_asked_to_sign_the_person_in_afresh,
    webauthn_registration_checks_valkey_reauthentication_and_fails_closed,
);
