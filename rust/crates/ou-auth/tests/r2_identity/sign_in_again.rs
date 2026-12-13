//! Sign In Again (#10217): the Dashboard opens a provider's sign-in with
//! `?reauthenticate=true` (`REAUTHENTICATE_QUERY_PARAM`), and the provider
//! is asked to have the person sign in afresh - never in a sign-in the
//! mobile app started, which has no prompt to show.

use crate::common::{query_value, saml_provider, App, Idp, TestResult, HOST, PROJECT, SECRET};
use axum::body::Body;
use axum::http::{header, Method, Request};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use flate2::read::DeflateDecoder;
use ou_auth::oidc::{GoogleSignInConfig, MicrosoftSignInConfig};
use ou_auth::router::OidcProviderConfig;
use ou_auth::{AuthConfig, HttpProtocol};
use std::io::Read;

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

ou_auth::twin_tests!(
    google_and_microsoft_are_asked_to_sign_the_person_in_afresh,
    a_saml_provider_is_asked_to_force_a_fresh_sign_in,
    an_oidc_provider_is_asked_to_sign_the_person_in_afresh,
);
