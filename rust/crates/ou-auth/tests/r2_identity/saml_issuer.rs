//! A SAML sign-in takes an assertion only from the identity provider the
//! provider names: its Issuer must be the configured Issuer URL, character
//! for character, in every scope (Node's `SSO.ts`, `GlobalSSO.ts`,
//! `StatusPageSSO.ts`, `DashboardSSO.ts` and `FormSSO.ts`).

use crate::common::{saml_provider, App, Idp, TestResult, HOST, PROJECT, PROVIDER};
use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_auth::router::{PrivateResourceConfig, PrivateResourceKind};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::HttpProtocol;
use serde_json::Value;
use uuid::Uuid;

const ELSEWHERE: &str = "https://elsewhere.example.com";

/// An assertion signed with the provider's own key, but naming another
/// Issuer, is refused in each scope's words, before it is claimed: the very
/// same assertion signs in once the provider's Issuer URL is the one it
/// names. Before, the Issuer was never compared, so any issuer the
/// certificate's holder named was taken.
async fn an_assertion_from_another_issuer_is_refused_in_every_scope() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    app.seed_project_saml(&idp, 10);
    let global = Uuid::new_v4().to_string();
    let mut global_provider = saml_provider(&global, &idp, &[]);
    global_provider.owner_id = None;
    app.store.seed_saml_provider(global_provider);

    let issuer_url = "Issuer URL does not match";
    let dashboard_words = "The identity provider that signed this response is not the one this dashboard trusts. Ask the dashboard's team to check the provider's Issuer URL.";
    let form_words = "The identity provider that signed this response is not the one this form trusts. Ask the form's team to check the provider's Issuer URL.";
    let mut cases = vec![
        (
            PROVIDER.to_string(),
            Some(PROJECT.to_string()),
            format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"),
            SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER),
            issuer_url,
        ),
        (
            global.clone(),
            None,
            format!("/api/identity/global-idp-login/{global}"),
            SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &global),
            issuer_url,
        ),
    ];
    for (kind, path, words) in [
        (PrivateResourceKind::StatusPage, "status-page", issuer_url),
        (PrivateResourceKind::Dashboard, "dashboard", dashboard_words),
        (PrivateResourceKind::Form, "form", form_words),
    ] {
        let (resource, provider) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: resource.clone(),
            project_id: resource.clone(),
            require_sign_in: true,
            allow_password_sign_in: false,
            public_url: format!("https://{path}.example.com/"),
            name: "Private Page".to_string(),
            allow_magic_link_sign_in: true,
        });
        let mut private_provider = saml_provider(&provider, &idp, &[]);
        private_provider.owner_id = Some(resource.clone());
        app.store.seed_saml_provider(private_provider);
        let sp = match kind {
            PrivateResourceKind::StatusPage => SamlServiceProvider::for_status_page_sso(
                HttpProtocol::Https,
                HOST,
                &resource,
                &provider,
            ),
            PrivateResourceKind::Dashboard => SamlServiceProvider::for_dashboard_sso(
                HttpProtocol::Https,
                HOST,
                &resource,
                &provider,
            ),
            PrivateResourceKind::Form => {
                SamlServiceProvider::for_form_sso(HttpProtocol::Https, HOST, &resource, &provider)
            }
        };
        let acs = format!("/api/identity/{path}-idp-login/{resource}/{provider}");
        cases.push((provider, Some(resource), acs, sp, words));
    }

    let mut responses = Vec::new();
    for (_, _, acs, sp, words) in &cases {
        let response = STANDARD.encode(idp.response_from(sp, "ada@example.com", ELSEWHERE)?);
        let (status, _, body) = app.post_form(acs, &[("SAMLResponse", &response)]).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{acs}");
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(body["message"], *words, "{acs}");
        responses.push(response);
    }

    for ((provider, owner, acs, _, _), response) in cases.iter().zip(&responses) {
        let mut trusted = saml_provider(provider, &idp, &[crate::common::TEAM]);
        trusted.owner_id = owner.clone();
        trusted.issuer_url = ELSEWHERE.to_string();
        app.store.seed_saml_provider(trusted);
        let (status, _, _) = app.post_form(acs, &[("SAMLResponse", response)]).await?;
        assert_eq!(status, StatusCode::SEE_OTHER, "{acs}");
    }
    Ok(())
}

ou_auth::twin_tests!(an_assertion_from_another_issuer_is_refused_in_every_scope,);
