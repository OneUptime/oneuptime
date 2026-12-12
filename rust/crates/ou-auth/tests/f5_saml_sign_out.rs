//! A SAML identity provider's own sign-out (`/idp-logout`), as Node's
//! `SamlSingleLogoutEndpoint` takes it: it ends the sessions of the person
//! it names that a sign-in through that provider gave, and nothing else.

mod f5_common;

use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use f5_common::{user, App, TestResult, HOST, SECRET};
use ou_auth::router::{IdentityStore, SamlProviderConfig};
use ou_auth::saml::{
    cert_pem_to_raw_b64, SamlServiceProvider, SamlSigningKey, SAML2_ASSERTION_NS,
    SAML_BEARER_METHOD, SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS,
};
use ou_auth::xml_dsig::{build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::json;

const PROJECT: &str = "5d0f4a6b-7c8e-4f9a-8b1c-2d3e4f5a6b7c";
const TEAM: &str = "6e1a5b7c-8d9f-4a0b-9c2d-3e4f5a6b7c8d";
const PROVIDER: &str = "7f2b6c8d-9e0a-4b1c-ad3e-4f5a6b7c8d9e";
const ISSUER: &str = "https://idp.example.com";

struct Idp {
    key: RsaKeyPair,
    cert: String,
}

fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

impl Idp {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let cert = build_self_signed_rsa_x509_pem(&key, "idp.example.com")?;
        Ok(Self { key, cert })
    }

    /// A signed response naming `email`, with `SessionIndex="_si_1"`.
    fn response(
        &self,
        sp: &SamlServiceProvider,
        email: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let now = Utc::now();
        let (nb, noa, at) = (
            (now - Duration::seconds(30)).to_rfc3339(),
            (now + Duration::seconds(300)).to_rfc3339(),
            now.to_rfc3339(),
        );
        let assertion_id = format!("_a_{}", now.timestamp_nanos_opt().unwrap_or_default());
        let assertion = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="{assertion_id}" Version="2.0" IssueInstant="{at}"><saml:Issuer>{ISSUER}</saml:Issuer><saml:Subject><saml:NameID>{email}</saml:NameID><saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{noa}"/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{nb}" NotOnOrAfter="{noa}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AuthnStatement AuthnInstant="{at}" SessionIndex="_si_1"><saml:AuthnContext><saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></saml:AuthnContext></saml:AuthnStatement></saml:Assertion>"#,
            sp.reply_url, sp.entity_id
        );
        let signature = build_enveloped_rsa_sha256_signature_xml(
            &assertion,
            &assertion_id,
            &self.key,
            Some(&cert_pem_to_raw_b64(&self.cert)?),
        )?;
        let assertion = assertion.replace("</saml:Issuer>", &format!("</saml:Issuer>{signature}"));
        Ok(format!(
            r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="_r_{assertion_id}" Version="2.0" IssueInstant="{at}" Destination="{}"><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{ISSUER}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{assertion}</samlp:Response>"#,
            sp.reply_url
        ))
    }

    /// A signed `<LogoutRequest>` naming `email` (and `session_index`).
    fn logout_request(
        &self,
        sp: &SamlServiceProvider,
        id: &str,
        email: &str,
        session_index: Option<&str>,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let destination = sp.single_logout_url.as_deref().ok_or("single logout url")?;
        let index = session_index
            .map(|i| format!("<samlp:SessionIndex>{i}</samlp:SessionIndex>"))
            .unwrap_or_default();
        let request = format!(
            r#"<samlp:LogoutRequest xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="{id}" Version="2.0" IssueInstant="{}" Destination="{destination}"><saml:Issuer>{ISSUER}</saml:Issuer><saml:NameID>{email}</saml:NameID>{index}</samlp:LogoutRequest>"#,
            Utc::now().to_rfc3339()
        );
        let signature = build_enveloped_rsa_sha256_signature_xml(&request, id, &self.key, None)?;
        Ok(request.replace("</saml:Issuer>", &format!("</saml:Issuer>{signature}")))
    }
}

async fn post_form(
    app: &App,
    uri: &str,
    fields: &[(&str, &str)],
) -> Result<StatusCode, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form(fields)))?;
    Ok(app.send(request).await?.0)
}

async fn live_sessions(app: &App, email: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let account = app
        .store
        .find_user_by_email(email)
        .await?
        .ok_or("account")?;
    Ok(app.store.list_user_sessions(&account.id).await?.len())
}

#[tokio::test]
async fn a_providers_sign_out_ends_only_the_sessions_it_gave() -> TestResult {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.saml_signing_key = Some(SamlSigningKey::generate(HOST)?);
    let app = App::with_config(config)?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store.seed_saml_provider(SamlProviderConfig {
        id: PROVIDER.to_string(),
        owner_id: Some(PROJECT.to_string()),
        name: "Project IdP".to_string(),
        description: "A project's own identity provider".to_string(),
        is_enabled: true,
        sign_on_url: format!("{ISSUER}/sso"),
        sign_out_url: None,
        issuer_url: ISSUER.to_string(),
        public_certificate_pem: idp.cert.clone(),
        default_team_ids: vec![TEAM.to_string()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let logout = format!("/api/identity/idp-logout/{PROJECT}/{PROVIDER}");

    // Someone who never signed in through this provider: its sign-out
    // naming them ends nothing of theirs.
    app.store
        .upsert_user(user("admin@example.com", "Admin-Password-1")?)
        .await?;
    let (status, _, _) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "admin@example.com", "password": "Admin-Password-1" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let request = idp.logout_request(&sp, "_lo_admin", "admin@example.com", None)?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live_sessions(&app, "admin@example.com").await?, 1);

    // Someone who did: the session this provider gave ends, the one their
    // password gave does not.
    let response = idp.response(&sp, "member@example.com")?;
    let acs = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let status = post_form(&app, &acs, &[("SAMLResponse", &STANDARD.encode(response))]).await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    let mut member = app
        .store
        .find_user_by_email("member@example.com")
        .await?
        .ok_or("member")?;
    member.password_hash =
        ou_auth::crypto_tokens::PasswordHash::hash("Member-Password-1", "member-salt", SECRET)?;
    member.password_salt = Some("member-salt".to_string());
    member.is_password_generated = false;
    app.store.upsert_user(member).await?;
    let (status, _, _) = app
        .post(
            "/api/identity/login",
            json!({ "data": { "email": "member@example.com", "password": "Member-Password-1" } }),
            &[],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 2);

    // Another of the person's sessions at the provider names none of ours.
    let other = idp.logout_request(&sp, "_lo_other", "member@example.com", Some("_si_9"))?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(other))]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 2);

    let ours = idp.logout_request(&sp, "_lo_ours", "member@example.com", Some("_si_1"))?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(ours))]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 1);

    // Nobody by that name: nothing to end.
    let nobody = idp.logout_request(&sp, "_lo_nobody", "nobody@example.com", None)?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(nobody))]).await?;
    assert_eq!(status, StatusCode::OK);
    Ok(())
}
