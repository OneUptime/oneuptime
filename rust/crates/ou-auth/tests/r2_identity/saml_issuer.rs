//! A SAML sign-in takes an assertion only from the identity provider the
//! provider names: its Issuer must be the configured Issuer URL, character
//! for character, in every scope (Node's `SSO.ts`, `GlobalSSO.ts`,
//! `StatusPageSSO.ts`, `DashboardSSO.ts` and `FormSSO.ts`).

use crate::common::{saml_provider, App, Idp, SamlPlace, TestResult};
use axum::http::StatusCode;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use serde_json::Value;

const ELSEWHERE: &str = "https://elsewhere.example.com";

/// An assertion signed with the provider's own key, but naming another
/// Issuer, is refused in each scope's words, before it is claimed: the very
/// same assertion signs in once the provider's Issuer URL is the one it
/// names. Before, the Issuer was never compared, so any issuer the
/// certificate's holder named was taken.
async fn an_assertion_from_another_issuer_is_refused_in_every_scope() -> TestResult {
    let app = App::new()?;
    app.knows("ada@example.com").await?;
    let idp = Idp::new()?;
    let issuer_url = "Issuer URL does not match";
    let dashboard_words = "The identity provider that signed this response is not the one this dashboard trusts. Ask the dashboard's team to check the provider's Issuer URL.";
    let form_words = "The identity provider that signed this response is not the one this form trusts. Ask the form's team to check the provider's Issuer URL.";
    let words = [
        issuer_url,
        issuer_url,
        issuer_url,
        dashboard_words,
        form_words,
    ];
    let places = app.seed_saml_of_every_kind(&idp);

    let mut responses = Vec::new();
    for (SamlPlace { acs, sp, .. }, words) in places.iter().zip(words) {
        let response = STANDARD.encode(idp.response_from(sp, "ada@example.com", ELSEWHERE)?);
        let (status, _, body) = app.post_form(acs, &[("SAMLResponse", &response)]).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{acs}");
        let body: Value = serde_json::from_slice(&body)?;
        assert_eq!(body["message"], words, "{acs}");
        responses.push(response);
    }

    for (place, response) in places.iter().zip(&responses) {
        let mut trusted = saml_provider(&place.provider, &idp, &[crate::common::TEAM]);
        trusted.owner_id = place.owner.clone();
        trusted.issuer_url = ELSEWHERE.to_string();
        app.store.seed_saml_provider(trusted);
        let acs = &place.acs;
        let (status, _, _) = app.post_form(acs, &[("SAMLResponse", response)]).await?;
        assert_eq!(status, StatusCode::FOUND, "{acs}");
    }
    Ok(())
}

ou_auth::twin_tests!(an_assertion_from_another_issuer_is_refused_in_every_scope,);
