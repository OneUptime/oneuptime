//! What a private sign-in answers, as Node's routes answer it (#14011): a
//! status page's private user as `BaseModel.toJSON` writes a
//! `StatusPagePrivateUser`, with the access token in `_miscData` for a
//! password sign-in and a refresh; a dashboard's or a form's address alone
//! (`sendSignedIn`). The tokens themselves travel in the cookies. The JSON
//! here is what Node's own `BaseModel.toJSON` gave for this private user.

use crate::common::{saml_provider, App, Idp, TestResult, HOST, SECRET};
use axum::http::{header, HeaderMap, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::crypto_tokens::{cookie_names, PasswordHash};
use ou_auth::router::{
    IdentityStore, PrivateResourceConfig, PrivateResourceKind, PrivateUserRecord,
};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::HttpProtocol;
use serde_json::{json, Value};

const ADA: &str = "ada@example.com";
pub(crate) const PRIVATE_USER: &str = "6f1b8c2e-4d3a-4b5c-9d8e-7f6a5b4c3d2e";
pub(crate) const STATUS_PAGE: &str = "7a2c9d3f-1e2b-4c3d-8e9f-0a1b2c3d4e5f";
pub(crate) const DASHBOARD: &str = "8b3d0e4a-2f3c-4d4e-9f0a-1b2c3d4e5f60";
pub(crate) const FORM: &str = "9c4e1f5b-3a4d-4e5f-8a1b-2c3d4e5f6071";
const PAGE_PROJECT: &str = "1b2c3d4e-5f6a-4b7c-8d9e-0f1a2b3c4d5e";

/// What `BaseModel.toJSON` gave for the status page's private user at
/// `Ada@Example.com`, of `STATUS_PAGE` in `PAGE_PROJECT`.
fn node_status_page_user() -> Value {
    json!({
        "_id": PRIVATE_USER,
        "projectId": { "_type": "ObjectID", "value": PAGE_PROJECT },
        "statusPageId": { "_type": "ObjectID", "value": STATUS_PAGE },
        "email": { "_type": "Email", "value": ADA },
    })
}

fn password() -> String {
    ["Private", "Answer", "Password", "4"].join("-")
}

/// The SAML provider of `resource_id`: its id with the first group changed,
/// so each page has its own.
fn provider_of(resource_id: &str) -> String {
    format!("5a5a5a5a{}", &resource_id[8..])
}

/// `kind`'s `resource_id` in `PAGE_PROJECT`, which signs its visitors in
/// with a password or through its own SAML provider, and its private user
/// at `ADA`.
pub(crate) async fn seed(
    app: &App,
    idp: &Idp,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    app.store.seed_private_resource(PrivateResourceConfig {
        kind,
        resource_id: resource_id.to_string(),
        project_id: PAGE_PROJECT.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        allow_magic_link_sign_in: false,
        public_url: "https://pages.example.com/".to_string(),
        name: "Acme".to_string(),
    });
    let mut provider = saml_provider(&provider_of(resource_id), idp, &[]);
    provider.owner_id = Some(resource_id.to_string());
    app.store.seed_saml_provider(provider);
    let salt = PasswordHash::generate_salt();
    app.store
        .upsert_private_user(PrivateUserRecord {
            id: PRIVATE_USER.to_string(),
            kind,
            resource_id: resource_id.to_string(),
            project_id: PAGE_PROJECT.to_string(),
            email: ADA.to_string(),
            password_hash: PasswordHash::hash(&password(), &salt, SECRET)?,
            password_salt: Some(salt),
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    Ok(())
}

/// Where `kind`'s route `name` is, for `resource_id`.
pub(crate) fn route(kind: PrivateResourceKind, name: &str, resource_id: &str) -> String {
    match (kind, name) {
        (PrivateResourceKind::StatusPage, "login") => "/status-page/login".to_string(),
        (PrivateResourceKind::StatusPage, _) => format!("/status-page/{name}/{resource_id}"),
        (PrivateResourceKind::Dashboard, _) => {
            format!("/api/dashboard/private-user/{name}/{resource_id}")
        }
        (PrivateResourceKind::Form, _) => format!("/api/form/private-user/{name}/{resource_id}"),
    }
}

/// The `Cookie` header a browser sends back from `headers`' cookies.
pub(crate) fn cookies_of(headers: &HeaderMap) -> String {
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|cookie| cookie.split(';').next())
        .filter(|pair| !pair.ends_with('='))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The value of the cookie `name` among `headers`' cookies.
fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|cookie| cookie.split(';').next())
        .find_map(|pair| pair.strip_prefix(&prefix).map(ToString::to_string))
}

/// Signs in to `kind`'s `resource_id` with the password.
pub(crate) async fn sign_in(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let mut data = json!({ "email": ADA, "password": password() });
    if kind == PrivateResourceKind::StatusPage {
        data["statusPageId"] = json!(resource_id);
    }
    app.post(&route(kind, "login", resource_id), json!({ "data": data }))
        .await
}

/// Renews the session `cookies` hold on `kind`'s `resource_id`.
pub(crate) async fn refresh(
    app: &App,
    kind: PrivateResourceKind,
    resource_id: &str,
    cookies: &str,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let request = axum::http::Request::builder()
        .method(axum::http::Method::POST)
        .uri(route(kind, "refresh-token", resource_id))
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, cookies)
        .body(axum::body::Body::from("{}"))?;
    let (status, headers, bytes) = app.send(request).await?;
    Ok((status, headers, serde_json::from_slice(&bytes)?))
}

/// Signs in through the page's SAML provider and exchanges the code it
/// hands back.
pub(crate) async fn exchange_code(
    app: &App,
    idp: &Idp,
    kind: PrivateResourceKind,
    resource_id: &str,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let provider = provider_of(resource_id);
    let (sp, path) = match kind {
        PrivateResourceKind::StatusPage => (
            SamlServiceProvider::for_status_page_sso(
                HttpProtocol::Https,
                HOST,
                resource_id,
                &provider,
            ),
            "status-page",
        ),
        PrivateResourceKind::Dashboard => (
            SamlServiceProvider::for_dashboard_sso(
                HttpProtocol::Https,
                HOST,
                resource_id,
                &provider,
            ),
            "dashboard",
        ),
        PrivateResourceKind::Form => (
            SamlServiceProvider::for_form_sso(HttpProtocol::Https, HOST, resource_id, &provider),
            "form",
        ),
    };
    let response = STANDARD.encode(idp.response(&sp, ADA)?);
    let acs = format!("/api/identity/{path}-idp-login/{resource_id}/{provider}");
    let (status, headers, _) = app.post_form(&acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND, "{acs}");
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or("no Location")?;
    let code = crate::common::query_value(location, "loginCode")?;
    app.post(
        &route(kind, "exchange-login-code", resource_id),
        json!({ "loginCode": code }),
    )
    .await
}

/// A status page answers its private user, as Node's `BaseModel.toJSON`
/// writes it: with the access token in `_miscData` after a password
/// sign-in and a refresh, as its cookie holds it; without, after an SSO
/// sign-in's code is exchanged. Before, each answered `{token,
/// refreshToken, sessionId}`, which the status page does not read.
async fn a_status_page_answers_its_private_user_as_node_does() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let kind = PrivateResourceKind::StatusPage;
    seed(&app, &idp, kind, STATUS_PAGE).await?;
    let token_cookie = cookie_names::status_page_token_cookie(STATUS_PAGE);

    let (status, headers, answer) = sign_in(&app, kind, STATUS_PAGE).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let token = cookie_value(&headers, &token_cookie).ok_or("no token cookie")?;
    let mut expected = node_status_page_user();
    expected["_miscData"] = json!({ "token": token });
    assert_eq!(answer, expected);

    let (status, headers, answer) = refresh(&app, kind, STATUS_PAGE, &cookies_of(&headers)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let renewed = cookie_value(&headers, &token_cookie).ok_or("no renewed token cookie")?;
    let mut expected = node_status_page_user();
    expected["_miscData"] = json!({ "token": renewed });
    assert_eq!(answer, expected);

    let (status, headers, answer) = exchange_code(&app, &idp, kind, STATUS_PAGE).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer, node_status_page_user());
    assert!(cookie_value(&headers, &token_cookie).is_some());
    Ok(())
}

/// A dashboard and a form answer the address alone, as Node's
/// `sendSignedIn` does, whether signed in with the password, renewed, or
/// signed in through SSO.
async fn a_dashboard_and_a_form_answer_the_address_alone() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    for (kind, resource_id) in [
        (PrivateResourceKind::Dashboard, DASHBOARD),
        (PrivateResourceKind::Form, FORM),
    ] {
        seed(&app, &idp, kind, resource_id).await?;
        let address = json!({ "email": ADA });

        let (status, headers, answer) = sign_in(&app, kind, resource_id).await?;
        assert_eq!((status, &answer), (StatusCode::OK, &address), "{kind:?}");

        let cookies = cookies_of(&headers);
        let (status, _, answer) = refresh(&app, kind, resource_id, &cookies).await?;
        assert_eq!((status, &answer), (StatusCode::OK, &address), "{kind:?}");

        let (status, _, answer) = exchange_code(&app, &idp, kind, resource_id).await?;
        assert_eq!((status, &answer), (StatusCode::OK, &address), "{kind:?}");
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_status_page_answers_its_private_user_as_node_does,
    a_dashboard_and_a_form_answer_the_address_alone,
);
