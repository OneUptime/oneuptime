//! A SAML identity provider's sign-out at OneUptime's Single Logout URL
//! (`/idp-logout`, `/global-idp-logout`), as Node's
//! `SamlSingleLogoutEndpoint` answers it.

mod f5_common;

use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize};
use axum::body::Body;
use axum::http::{header, HeaderMap, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use f5_common::{App, TestResult, HOST, SECRET};
use ou_auth::router::{IdentityStore, SamlProviderConfig};
use ou_auth::saml::{
    cert_pem_to_raw_b64, SamlServiceProvider, SamlSigningKey, SAML2_ASSERTION_NS,
    SAML_BEARER_METHOD, SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS,
};
use ou_auth::xml_dsig::{build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem};
use ou_auth::{AuthConfig, HttpProtocol};

const PROJECT: &str = "3b8e2f41-6c1d-4a7e-9f20-5d4c3b2a1908";
const TEAM: &str = "4c9f3a52-7d2e-4b8f-8a31-6e5d4c3b2a19";
const PROVIDER: &str = "5da04b63-8e3f-4c90-9b42-7f6e5d4c3b2a";
const ISSUER: &str = "https://idp.example.com";
const IDP_SIGN_OUT: &str = "https://idp.example.com/slo";
const MEMBER: &str = "member@example.com";

type Answer = (StatusCode, HeaderMap, Vec<u8>);

struct Idp {
    key: RsaKeyPair,
    cert: String,
}

impl Idp {
    fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let cert = build_self_signed_rsa_x509_pem(&key, "idp.example.com")?;
        Ok(Self { key, cert })
    }

    /// A signed sign-in response naming `email`, with `SessionIndex="_si_1"`.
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
        let assertion_id = format!("_a_{}", uuid::Uuid::new_v4().simple());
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

    /// A `<LogoutRequest>` naming `email` and `SessionIndex="_si_1"`, sent to
    /// `sp`'s Single Logout URL.
    fn logout_request_xml(
        &self,
        sp: &SamlServiceProvider,
        id: &str,
        email: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let destination = sp.single_logout_url.as_deref().ok_or("single logout url")?;
        Ok(format!(
            r#"<samlp:LogoutRequest xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="{id}" Version="2.0" IssueInstant="{}" Destination="{destination}"><saml:Issuer>{ISSUER}</saml:Issuer><saml:NameID>{email}</saml:NameID><samlp:SessionIndex>_si_1</samlp:SessionIndex></samlp:LogoutRequest>"#,
            Utc::now().to_rfc3339()
        ))
    }

    /// `xml`, its root `id` signed with an enveloped signature after its Issuer.
    fn sign(&self, xml: &str, id: &str) -> Result<String, Box<dyn std::error::Error>> {
        let signature = build_enveloped_rsa_sha256_signature_xml(xml, id, &self.key, None)?;
        Ok(xml.replacen("</saml:Issuer>", &format!("</saml:Issuer>{signature}"), 1))
    }

    /// A signed POST `<LogoutRequest>`.
    fn logout_request(
        &self,
        sp: &SamlServiceProvider,
        id: &str,
        email: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        self.sign(&self.logout_request_xml(sp, id, email)?, id)
    }
}

fn form(fields: &[(&str, &str)]) -> String {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(fields)
        .finish()
}

async fn post_form(
    app: &App,
    uri: &str,
    fields: &[(&str, &str)],
) -> Result<Answer, Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form(fields)))?;
    app.send(request).await
}

fn location(answer: &Answer) -> &str {
    answer
        .1
        .get(header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .unwrap_or_default()
}

async fn live_sessions(app: &App, email: &str) -> Result<usize, Box<dyn std::error::Error>> {
    let Some(account) = app.store.find_user_by_email(email).await? else {
        return Ok(0);
    };
    Ok(app.store.list_user_sessions(&account.id).await?.len())
}

fn provider(id: &str, owner_id: Option<&str>, idp: &Idp) -> SamlProviderConfig {
    SamlProviderConfig {
        id: id.to_string(),
        owner_id: owner_id.map(str::to_string),
        name: format!("IdP {id}"),
        description: "An identity provider".to_string(),
        is_enabled: true,
        sign_on_url: format!("{ISSUER}/sso"),
        sign_out_url: Some(IDP_SIGN_OUT.to_string()),
        sign_out_of_identity_provider: true,
        issuer_url: ISSUER.to_string(),
        public_certificate_pem: idp.cert.clone(),
        default_team_ids: vec![TEAM.to_string()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

fn saml_app() -> Result<App, Box<dyn std::error::Error>> {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.saml_signing_key = Some(SamlSigningKey::generate(HOST)?);
    App::with_config(config)
}

/// The member signs in through the project's provider: one live session.
async fn sign_in(app: &App, idp: &Idp, sp: &SamlServiceProvider) -> TestResult {
    let response = STANDARD.encode(idp.response(sp, MEMBER)?);
    let acs = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let answer = post_form(app, &acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(answer.0, StatusCode::SEE_OTHER);
    Ok(())
}

/// What a sign-out message for a provider that takes none is answered with.
fn is_not_set_up(answer: &Answer) -> bool {
    answer.0 == StatusCode::NOT_FOUND
}

/// Node's `findSamlProviderThatSignsOut`: a provider takes the identity
/// provider's sign-out only while "Sign Out of the Identity Provider Too"
/// is on, with a Sign Out URL a browser may be sent to, an Issuer and a
/// certificate, and only when the path names it and its project by UUIDs.
#[tokio::test]
async fn only_a_provider_that_signs_out_takes_a_sign_out() -> TestResult {
    let app = saml_app()?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp));
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    sign_in(&app, &idp, &sp).await?;
    assert_eq!(live_sessions(&app, MEMBER).await?, 1);
    let logout = format!("/api/identity/idp-logout/{PROJECT}/{PROVIDER}");

    let not_signing_out: [fn(&mut SamlProviderConfig); 7] = [
        |p| p.sign_out_of_identity_provider = false,
        |p| p.sign_out_url = None,
        |p| p.sign_out_url = Some("javascript:alert(1)".to_string()),
        |p| p.sign_out_url = Some("https://user:secret@idp.example.com/slo".to_string()),
        |p| p.sign_out_url = Some("https://idp.example.com/slo#fragment".to_string()),
        |p| p.issuer_url = String::new(),
        |p| p.public_certificate_pem = String::new(),
    ];
    for (index, change) in not_signing_out.iter().enumerate() {
        let mut changed = provider(PROVIDER, Some(PROJECT), &idp);
        change(&mut changed);
        app.store.seed_saml_provider(changed);
        let request = idp.logout_request(&sp, &format!("_lo_{index}"), MEMBER)?;
        let answer =
            post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
        assert!(is_not_set_up(&answer), "case {index}: {}", answer.0);
        assert_eq!(live_sessions(&app, MEMBER).await?, 1, "case {index}");
    }

    // A provider and project whose IDs are not UUIDs are no provider's.
    app.store
        .seed_project("p1", vec![TEAM.to_string()], Some(10));
    app.store
        .seed_saml_provider(provider("sso-1", Some("p1"), &idp));
    let named = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, "p1", "sso-1");
    let request = idp.logout_request(&named, "_lo_named", MEMBER)?;
    let answer = post_form(
        &app,
        "/api/identity/idp-logout/p1/sso-1",
        &[("SAMLRequest", &STANDARD.encode(request))],
    )
    .await?;
    assert!(is_not_set_up(&answer));

    // Set up to sign people out, with space around its Sign Out URL: the
    // sign-out is taken, and answered at the URL trimmed.
    let mut on = provider(PROVIDER, Some(PROJECT), &idp);
    on.sign_out_url = Some(format!("  {IDP_SIGN_OUT}\n"));
    app.store.seed_saml_provider(on);
    let request = idp.logout_request(&sp, "_lo_on", MEMBER)?;
    let answer = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
    assert!(location(&answer).starts_with(&format!("{IDP_SIGN_OUT}?SAMLResponse=")));
    assert_eq!(live_sessions(&app, MEMBER).await?, 0);
    Ok(())
}
