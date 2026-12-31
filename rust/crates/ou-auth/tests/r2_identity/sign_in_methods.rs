//! What a sign-in page asks first, answered as Node answers it
//! (`SignInMethods.ts`, `SsoSignInMethods`): the server's own providers by
//! name, whether it requires single sign-on, and which ways in are on; and
//! the providers one project's sign-in page offers. No cache keeps either.

use crate::common::{App, TestResult, HOST, PROJECT, SECRET};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use http::HeaderMap;
use ou_auth::oidc::{GoogleSignInConfig, MicrosoftSignInConfig};
use ou_auth::router::{
    GlobalAuthSettings, OidcProviderConfig, PrivateResourceConfig, PrivateResourceKind,
    SamlProviderConfig,
};
use ou_auth::saml::GlobalSsoAttachment;
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::{json, Value};

/// Another project, which `PROJECT`'s page has nothing of.
const OTHER: &str = "4e5f6a7b-8c9d-4e0f-9a1b-2c3d4e5f6a7b";

/// Provider ID `n`, which sorts by `n`.
fn id(n: u8) -> String {
    format!("{n}{n}{n}{n}{n}{n}{n}{n}-0000-4000-8000-000000000000")
}

fn saml(n: u8, owner: Option<&str>, name: &str, description: &str) -> SamlProviderConfig {
    SamlProviderConfig {
        id: id(n),
        owner_id: owner.map(str::to_string),
        name: name.to_string(),
        description: description.to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: String::new(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

fn oidc(n: u8, owner: Option<&str>, name: &str, description: &str) -> OidcProviderConfig {
    OidcProviderConfig {
        id: id(n),
        owner_id: owner.map(str::to_string),
        name: name.to_string(),
        description: description.to_string(),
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
        sign_out_of_identity_provider: false,
        global_attachments: vec![],
    }
}

fn attached(project: &str, is_enabled: bool) -> GlobalSsoAttachment {
    GlobalSsoAttachment {
        project_id: project.to_string(),
        is_enabled,
        valid_team_ids: vec![],
    }
}

fn listed(kind: &str, n: u8, name: &str, description: &str) -> Value {
    json!({ "type": kind, "id": id(n), "name": name, "description": description })
}

/// What `app` answers a `GET` of `uri`: its status, headers and JSON.
async fn ask(
    app: &App,
    uri: &str,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("/api/identity{uri}"))
        .header(header::HOST, HOST)
        .body(Body::empty())?;
    let (status, headers, body) = app.send(request).await?;
    Ok((status, headers, serde_json::from_slice(&body)?))
}

/// Whether `headers` keep every cache from keeping the answer
/// (`Response.setNoCacheHeaders`).
fn kept_by_no_cache(headers: &HeaderMap) -> bool {
    let read = |name: &str| headers.get(name).and_then(|value| value.to_str().ok());
    read("cache-control") == Some("no-store, no-cache, must-revalidate")
        && read("pragma") == Some("no-cache")
        && read("expires") == Some("0")
}

/// The server's sign-in methods: its own enabled providers, their names
/// and descriptions trimmed, none without a name, by name - case and
/// accents aside - then type, then ID; whether it requires SSO, and then
/// whether any project has a provider on; sign-in links, on unless SSO is
/// required or they are turned off; and Google's and Microsoft's sign-in,
/// on when set up.
async fn the_servers_sign_in_methods_are_answered_in_nodes_shape() -> TestResult {
    let app = App::new()?;
    app.store
        .seed_saml_provider(saml(1, None, "  Zeta  ", " Okta "));
    app.store.seed_saml_provider(saml(2, None, "Álpha", ""));
    app.store
        .seed_oidc_provider(oidc(3, None, "alpha", "Entra"));
    app.store
        .seed_oidc_provider(oidc(4, None, "   ", "Nameless"));
    let mut off = saml(5, None, "Beta", "");
    off.is_enabled = false;
    app.store.seed_saml_provider(off);
    app.store
        .seed_saml_provider(saml(6, Some(PROJECT), "Project's", ""));
    let (status, headers, answer) = ask(&app, "/sign-in-methods").await?;
    let methods = |is_sso_required: bool, has_project: bool, links: bool| {
        json!({
            "isSsoRequired": is_sso_required,
            "ssoProviders": [
                listed("GlobalOIDC", 3, "alpha", "Entra"),
                listed("GlobalSSO", 2, "Álpha", ""),
                listed("GlobalSSO", 1, "Zeta", "Okta"),
            ],
            "hasProjectSsoProviders": has_project,
            "isMagicLinkLoginEnabled": links,
            "isGoogleSignInEnabled": false,
            "isMicrosoftSignInEnabled": false,
            "isMobileSsoHandOffSupported": true,
        })
    };
    assert_eq!(
        (status, answer),
        (StatusCode::OK, methods(false, false, true))
    );
    assert!(kept_by_no_cache(&headers), "{headers:?}");

    let required = GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    };
    app.store.set_global_settings(required.clone());
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    assert_eq!(answer, methods(true, true, false));
    let mut project_off = saml(6, Some(PROJECT), "Project's", "");
    project_off.is_enabled = false;
    app.store.seed_saml_provider(project_off);
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    assert_eq!(answer, methods(true, false, false));

    let links_off = GlobalAuthSettings {
        disable_magic_link_login: true,
        ..GlobalAuthSettings::default()
    };
    app.store.set_global_settings(links_off);
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    assert_eq!(answer, methods(false, false, false));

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
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    let on = json!([true, true]);
    assert_eq!(
        json!([
            answer["isGoogleSignInEnabled"],
            answer["isMicrosoftSignInEnabled"]
        ]),
        on
    );
    Ok(())
}

/// Names Node's collation finds alike - case and accents aside - are told
/// apart by type, then by ID; white space and punctuation come before other
/// symbols, symbols before digits, and digits before letters. The order is
/// the one Node's `byName` gives these.
async fn names_are_listed_in_the_order_nodes_collation_gives() -> TestResult {
    let app = App::new()?;
    app.store.seed_saml_provider(saml(1, None, "Beta", ""));
    app.store
        .seed_saml_provider(saml(2, None, "\u{2605} Star", ""));
    app.store.seed_saml_provider(saml(3, None, "1Password", ""));
    app.store.seed_saml_provider(saml(4, None, "- Dash", ""));
    app.store
        .seed_saml_provider(saml(5, None, "\u{c4}ltere", ""));
    app.store.seed_oidc_provider(oidc(6, None, "alpha", ""));
    app.store.seed_saml_provider(saml(8, None, "okta", ""));
    app.store.seed_saml_provider(saml(7, None, "Okta", ""));
    app.store.seed_oidc_provider(oidc(9, None, "OKTA", ""));
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    let in_nodes_order = json!([
        listed("GlobalSSO", 4, "- Dash", ""),
        listed("GlobalSSO", 2, "\u{2605} Star", ""),
        listed("GlobalSSO", 3, "1Password", ""),
        listed("GlobalOIDC", 6, "alpha", ""),
        listed("GlobalSSO", 5, "\u{c4}ltere", ""),
        listed("GlobalSSO", 1, "Beta", ""),
        listed("GlobalOIDC", 9, "OKTA", ""),
        listed("GlobalSSO", 7, "Okta", ""),
        listed("GlobalSSO", 8, "okta", ""),
    ]);
    assert_eq!(answer["ssoProviders"], in_nodes_order);
    Ok(())
}

/// A status page's provider is no project's: while single sign-on is
/// required, only a project's own provider that is on says a project has
/// one (`hasProjectSsoProviders`).
async fn a_status_pages_provider_is_no_projects() -> TestResult {
    let app = App::new()?;
    let required = GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    };
    app.store.set_global_settings(required);
    let page = "6a7b8c9d-0e1f-4a2b-8c3d-4e5f6a7b8c9d";
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: page.to_string(),
        project_id: PROJECT.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: String::new(),
        name: "Status".to_string(),
        allow_magic_link_sign_in: false,
    });
    app.store
        .seed_saml_provider(saml(1, Some(page), "Status page's", ""));
    app.store
        .seed_oidc_provider(oidc(2, Some(page), "Status page's", ""));
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    assert_eq!(answer["hasProjectSsoProviders"], json!(false));
    app.store.seed_project(PROJECT, vec![], None);
    app.store
        .seed_oidc_provider(oidc(3, Some(PROJECT), "Project's", ""));
    let (_, _, answer) = ask(&app, "/sign-in-methods").await?;
    assert_eq!(answer["hasProjectSsoProviders"], json!(true));
    Ok(())
}

/// A project's sign-in page offers its own enabled providers, then the
/// server's that reach it - each by name - and only the one its people
/// must sign in through, when it names one. A server provider kept to the
/// projects attached to it reaches those attached and on, or every project
/// while it has no attachments.
async fn a_projects_sign_in_methods_offer_its_own_then_the_servers_that_reach_it() -> TestResult {
    let app = App::new()?;
    app.store.seed_project(PROJECT, vec![], None);
    app.store.seed_project(OTHER, vec![], None);
    app.store
        .seed_saml_provider(saml(1, Some(PROJECT), "Okta", "Staff"));
    app.store
        .seed_oidc_provider(oidc(2, Some(PROJECT), " Entra ", ""));
    let mut off = saml(3, Some(PROJECT), "Old", "");
    off.is_enabled = false;
    app.store.seed_saml_provider(off);
    app.store
        .seed_saml_provider(saml(4, Some(OTHER), "Other's", ""));
    app.store
        .seed_saml_provider(saml(5, None, "Server SAML", ""));
    let mut reaching = oidc(6, None, "Attached OIDC", "");
    reaching.global_attachments = vec![attached(PROJECT, true)];
    app.store.seed_oidc_provider(reaching);
    let mut elsewhere = saml(7, None, "Elsewhere", "");
    elsewhere.global_attachments = vec![attached(OTHER, true)];
    app.store.seed_saml_provider(elsewhere);
    app.store
        .seed_oidc_provider(oidc(8, None, "Unattached OIDC", ""));
    let mut attachment_off = saml(9, None, "Attachment off", "");
    attachment_off.global_attachments = vec![attached(PROJECT, false)];
    app.store.seed_saml_provider(attachment_off);
    for n in [6, 7, 8, 9] {
        app.store.keep_to_attached_projects(&id(n));
    }

    let uri = format!("/project-sign-in-methods/{PROJECT}");
    let (status, headers, answer) = ask(&app, &uri).await?;
    let offered = json!({ "ssoProviders": [
        listed("ProjectOIDC", 2, "Entra", ""),
        listed("ProjectSSO", 1, "Okta", "Staff"),
        listed("GlobalOIDC", 6, "Attached OIDC", ""),
        listed("GlobalSSO", 5, "Server SAML", ""),
        listed("GlobalOIDC", 8, "Unattached OIDC", ""),
    ]});
    assert_eq!((status, answer), (StatusCode::OK, offered));
    assert!(kept_by_no_cache(&headers), "{headers:?}");

    app.store.require_provider(PROJECT, &id(6));
    let (_, _, answer) = ask(&app, &uri).await?;
    let required = json!({ "ssoProviders": [listed("GlobalOIDC", 6, "Attached OIDC", "")] });
    assert_eq!(answer, required);
    Ok(())
}

/// What is not a project's ID is refused, and a project not on the server
/// is thrown as gone (`ProjectGoneException`); neither is kept by a cache.
async fn a_project_that_is_not_one_or_is_gone_is_refused() -> TestResult {
    let app = App::new()?;
    let (status, headers, answer) = ask(&app, "/project-sign-in-methods/not-a-project").await?;
    let invalid = json!({ "message": "Invalid project id." });
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, invalid));
    assert!(kept_by_no_cache(&headers), "{headers:?}");
    let gone = "5F6A7B8C-9D0E-4F1A-8B2C-3D4E5F6A7B8C";
    let (status, headers, answer) = ask(&app, &format!("/project-sign-in-methods/{gone}")).await?;
    let thrown = json!({ "error": format!(
        "Project {} is not on this server any more, so nothing was changed or charged.",
        gone.to_lowercase()
    ) });
    assert_eq!((status, answer), (StatusCode::BAD_REQUEST, thrown));
    assert!(kept_by_no_cache(&headers), "{headers:?}");
    Ok(())
}

ou_auth::twin_tests!(
    the_servers_sign_in_methods_are_answered_in_nodes_shape,
    names_are_listed_in_the_order_nodes_collation_gives,
    a_status_pages_provider_is_no_projects,
    a_projects_sign_in_methods_offer_its_own_then_the_servers_that_reach_it,
    a_project_that_is_not_one_or_is_gone_is_refused,
);
