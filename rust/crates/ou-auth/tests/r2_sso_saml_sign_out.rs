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
    cert_pem_to_raw_b64, SamlLogoutMessageKind, SamlServiceProvider, SamlSigningKey,
    SamlSingleLogout, SAML2_ASSERTION_NS, SAML_BEARER_METHOD, SAML_PROTOCOL_NS,
    SAML_STATUS_REQUESTER, SAML_STATUS_RESPONDER, SAML_STATUS_SUCCESS,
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

/// Node's own renderings of `Message.ejs` with the title and sentence of
/// each of `SamlSingleLogoutEndpoint`'s pages (made with ejs from the view):
/// a provider that takes no sign-out, a sign-out the identity provider did
/// not confirm, and a request refused with no ID to answer.
const NOT_SET_UP: &[u8] = include_bytes!("r2_sso_fixtures/node_sign_out_not_set_up.html");
const NOT_CONFIRMED: &[u8] = include_bytes!("r2_sso_fixtures/node_sign_out_not_confirmed.html");
const REQUEST_REFUSED: &[u8] = include_bytes!("r2_sso_fixtures/node_sign_out_request_refused.html");

/// Whether `answer` is `page`, byte for byte, as Node's `Response.render`
/// answers it (200, as HTML), with `Response.setNoCacheHeaders`' headers.
fn is_node_page(answer: &Answer, page: &[u8]) -> bool {
    answer.0 == StatusCode::OK
        && answer.2 == page
        && header_of(answer, "content-type") == Some("text/html; charset=utf-8")
        && is_never_cached(answer)
}

fn header_of<'a>(answer: &'a Answer, name: &str) -> Option<&'a str> {
    answer.1.get(name).and_then(|v| v.to_str().ok())
}

/// Node's `Response.setNoCacheHeaders`, which every sign-out answer carries.
fn is_never_cached(answer: &Answer) -> bool {
    header_of(answer, "cache-control") == Some("no-store, no-cache, must-revalidate")
        && header_of(answer, "pragma") == Some("no-cache")
        && header_of(answer, "expires") == Some("0")
}

/// What a sign-out message for a provider that takes none is answered with.
fn is_not_set_up(answer: &Answer) -> bool {
    is_node_page(answer, NOT_SET_UP)
}

/// The `LogoutResponse` OneUptime answered a sign-out request with, at the
/// identity provider's Sign Out URL (`302`, never cached), read back as the
/// identity provider reads it: its XML and the RelayState sent with it.
fn answered(answer: &Answer) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    assert_eq!(answer.0, StatusCode::FOUND);
    assert!(is_never_cached(answer));
    let query = location(answer)
        .strip_prefix(&format!("{IDP_SIGN_OUT}?"))
        .ok_or("answered at the identity provider's Sign Out URL")?;
    let message = SamlSingleLogout::read_redirect_message(query)?;
    assert_eq!(message.kind, SamlLogoutMessageKind::Response);
    Ok((message.xml, message.relay_state))
}

/// Whether `xml` answers the request `id` with `status`.
fn answers(xml: &str, id: &str, status: &str) -> bool {
    xml.contains(&format!(r#"InResponseTo="{id}""#))
        && xml.contains(&format!(r#"<samlp:StatusCode Value="{status}"/>"#))
}

/// Node's `findSamlProviderThatSignsOut`: a provider takes the identity
/// provider's sign-out only while "Sign Out of the Identity Provider Too"
/// is on, with a Sign Out URL a browser may be sent to, an Issuer and a
/// certificate, and only when the path names it and its project by UUIDs.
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

/// The project's provider, set up to sign people out, the member signed in
/// through it once, and its Single Logout URL's path.
async fn signed_in() -> Result<(App, Idp, SamlServiceProvider, String), Box<dyn std::error::Error>>
{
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
    Ok((app, idp, sp, logout))
}

/// The query of an HTTP-Redirect message `name` (`SAMLRequest` or
/// `SAMLResponse`) carrying `xml` to `sp`'s Single Logout URL, signed with
/// `key`.
fn redirect_query(
    sp: &SamlServiceProvider,
    name: &str,
    xml: &str,
    key: &SamlSigningKey,
) -> Result<String, Box<dyn std::error::Error>> {
    let slo = sp.single_logout_url.as_deref().ok_or("single logout url")?;
    let url = SamlSingleLogout::build_signed_redirect_url(slo, name, xml, None, key)?;
    Ok(url.split_once('?').ok_or("query")?.1.to_string())
}

/// A `<LogoutResponse>` from the identity provider to `sp`'s Single Logout
/// URL, answering `in_response_to` with `status`.
fn logout_response_xml(
    sp: &SamlServiceProvider,
    in_response_to: &str,
    status: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let destination = sp.single_logout_url.as_deref().ok_or("single logout url")?;
    Ok(format!(
        r#"<samlp:LogoutResponse xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_resp_{}" Version="2.0" IssueInstant="{}" Destination="{destination}" InResponseTo="{in_response_to}"><saml:Issuer>{ISSUER}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{status}"/></samlp:Status></samlp:LogoutResponse>"#,
        uuid::Uuid::new_v4().simple(),
        Utc::now().to_rfc3339()
    ))
}

/// A request OneUptime cannot read as one sign-out message (Node's
/// `SamlSingleLogout.readMessage` refuses it) ends nothing, and is answered
/// with the page that says the identity provider did not confirm the
/// sign-out: what it was cannot be told.
async fn a_message_that_cannot_be_read_ends_nothing() -> TestResult {
    let (app, idp, sp, logout) = signed_in().await?;
    let request = STANDARD.encode(idp.logout_request(&sp, "_lo_both", MEMBER)?);
    // No message, both messages in the query or the form, or an empty one.
    let unreadable = [
        app.get(&logout, &[]).await?,
        app.get(&format!("{logout}?SAMLRequest=a&SAMLResponse=b"), &[])
            .await?,
        post_form(
            &app,
            &logout,
            &[("SAMLRequest", &request), ("SAMLResponse", &request)],
        )
        .await?,
        post_form(&app, &logout, &[("SAMLRequest", "")]).await?,
    ];
    for (index, answer) in unreadable.iter().enumerate() {
        assert!(
            is_node_page(answer, NOT_CONFIRMED),
            "case {index}: {}",
            answer.0
        );
    }
    assert_eq!(live_sessions(&app, MEMBER).await?, 1);
    Ok(())
}

/// A request OneUptime does not take - unsigned, or signed as it does not
/// check - ends nothing, and when it has an ID is answered `Requester` at
/// the identity provider's Sign Out URL, so the identity provider's
/// sign-out of its other apps goes on (Node's `takeLogoutRequest`). Its
/// RelayState goes back with the answer when it is 1 to 1024 characters
/// (`relayStateToEcho`).
async fn a_request_not_taken_is_answered_requester() -> TestResult {
    let (app, idp, sp, logout) = signed_in().await?;
    let unsigned = STANDARD.encode(idp.logout_request_xml(&sp, "_lo_unsigned", MEMBER)?);
    for (relay_state, echoed) in [
        (
            "back-to-the-app".to_string(),
            Some("back-to-the-app".to_string()),
        ),
        ("r".repeat(1024), Some("r".repeat(1024))),
        ("r".repeat(1025), None),
        // Counted in UTF-16 code units, as JavaScript counts a string.
        ("é".repeat(1024), Some("é".repeat(1024))),
        ("é".repeat(1025), None),
        (String::new(), None),
    ] {
        let answer = post_form(
            &app,
            &logout,
            &[("SAMLRequest", &unsigned), ("RelayState", &relay_state)],
        )
        .await?;
        let (xml, sent_back) = answered(&answer)?;
        assert!(
            answers(&xml, "_lo_unsigned", SAML_STATUS_REQUESTER),
            "{xml}"
        );
        assert_eq!(sent_back, echoed);
    }

    // The HTTP-Redirect binding: unsigned, signed with an algorithm OneUptime
    // does not check, with a signature that is not base64, or with a key
    // that is not the identity provider's.
    let other_key = SamlSigningKey::generate("other.example.com")?;
    let xml = idp.logout_request_xml(&sp, "_lo_redirect", MEMBER)?;
    let signed = redirect_query(&sp, "SAMLRequest", &xml, &other_key)?;
    let unsigned_query = signed.split_once("&SigAlg=").ok_or("SigAlg")?.0;
    let signed_octets = signed.split_once("&Signature=").ok_or("Signature")?.0;
    let queries = [
        unsigned_query.to_string(),
        signed.replace("rsa-sha256", "rsa-md5"),
        format!("{signed_octets}&Signature=%25%25"),
        signed.clone(),
    ];
    for (index, query) in queries.iter().enumerate() {
        let answer = app.get(&format!("{logout}?{query}"), &[]).await?;
        let (xml, _) = answered(&answer)?;
        assert!(
            answers(&xml, "_lo_redirect", SAML_STATUS_REQUESTER),
            "case {index}: {xml}"
        );
    }
    // A POST whose form carries no message is read from its query.
    let answer = post_form(
        &app,
        &format!("{logout}?{unsigned_query}"),
        &[("other", "x")],
    )
    .await?;
    assert!(answers(
        &answered(&answer)?.0,
        "_lo_redirect",
        SAML_STATUS_REQUESTER
    ));
    assert_eq!(live_sessions(&app, MEMBER).await?, 1);
    Ok(())
}

/// A request with no ID OneUptime can answer - not a well-formed
/// `LogoutRequest`, or one whose ID is missing, blank or longer than 256
/// characters - ends nothing, and is answered with the page that says it
/// was refused (Node's `peekRequestId`).
async fn a_request_with_no_id_to_answer_is_refused_with_a_page() -> TestResult {
    let (app, idp, sp, logout) = signed_in().await?;
    let xml = idp.logout_request_xml(&sp, "_lo_id", MEMBER)?;
    let no_id_to_answer = [
        "<samlp:LogoutRequest".to_string(),
        xml.replace(r#" ID="_lo_id""#, ""),
        xml.replace("_lo_id", "   "),
        xml.replace("_lo_id", &format!("_{}", "i".repeat(256))),
        xml.replace("LogoutRequest", "LogoutResponse"),
        xml.replace(SAML_PROTOCOL_NS, "urn:example:not-saml"),
    ];
    for (index, body) in no_id_to_answer.iter().enumerate() {
        let answer = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(body))]).await?;
        assert!(
            is_node_page(&answer, REQUEST_REFUSED),
            "case {index}: {}",
            answer.0
        );
    }

    // An ID of 256 characters is one to answer.
    let longest = format!("_{}", "i".repeat(255));
    let request = STANDARD.encode(xml.replace("_lo_id", &longest));
    let answer = post_form(&app, &logout, &[("SAMLRequest", &request)]).await?;
    assert!(answers(
        &answered(&answer)?.0,
        &longest,
        SAML_STATUS_REQUESTER
    ));
    assert_eq!(live_sessions(&app, MEMBER).await?, 1);
    Ok(())
}

/// A response that does not confirm a sign-out OneUptime asked for - not
/// one it sent, from another issuer, not Success, not a response at all -
/// is answered with the page that says the identity provider did not
/// confirm it; one that does sends the browser to the sign-in page (Node's
/// `takeLogoutResponse`). Neither ends a session: the browser's ended before
/// it left.
async fn only_a_response_that_confirms_our_sign_out_reaches_the_sign_in_page() -> TestResult {
    let (app, _idp, sp, logout) = signed_in().await?;
    let key = app
        .state
        .config
        .saml_signing_key
        .as_ref()
        .ok_or("signing key")?;
    let ours = SamlSingleLogout::create_request_id("ProjectSSO", PROVIDER, key, Utc::now());
    let not_ours = logout_response_xml(&sp, "_not_ours", SAML_STATUS_SUCCESS)?;
    let not_confirming = [
        not_ours.clone(),
        logout_response_xml(&sp, &ours, SAML_STATUS_RESPONDER)?,
        logout_response_xml(&sp, &ours, SAML_STATUS_SUCCESS)?
            .replace(ISSUER, "https://another-idp.example.com"),
        "<samlp:LogoutResponse".to_string(),
    ];
    for (index, xml) in not_confirming.iter().enumerate() {
        let answer = post_form(&app, &logout, &[("SAMLResponse", &STANDARD.encode(xml))]).await?;
        assert!(
            is_node_page(&answer, NOT_CONFIRMED),
            "case {index}: {}",
            answer.0
        );
    }
    // In the query, unsigned, it is read alike.
    let other_key = SamlSigningKey::generate("other.example.com")?;
    let query = redirect_query(&sp, "SAMLResponse", &not_ours, &other_key)?;
    let unsigned = query.split_once("&SigAlg=").ok_or("SigAlg")?.0;
    let answer = app.get(&format!("{logout}?{unsigned}"), &[]).await?;
    assert!(is_node_page(&answer, NOT_CONFIRMED));

    let confirming = STANDARD.encode(logout_response_xml(&sp, &ours, SAML_STATUS_SUCCESS)?);
    let answer = post_form(&app, &logout, &[("SAMLResponse", &confirming)]).await?;
    assert_eq!(answer.0, StatusCode::FOUND);
    assert_eq!(location(&answer), format!("https://{HOST}/accounts"));
    assert!(is_never_cached(&answer));
    assert_eq!(live_sessions(&app, MEMBER).await?, 1);
    Ok(())
}

/// A request OneUptime takes but whose sessions it cannot end - its
/// database is down - is answered `Responder`, so the identity provider
/// knows the person was not signed out here (Node's `takeLogoutRequest`);
/// once it can, the same person is signed out.
async fn a_request_whose_sessions_cannot_be_ended_is_answered_responder() -> TestResult {
    let (app, idp, sp, logout) = signed_in().await?;
    app.store.simulate_session_revocation_outage(true);
    let request = STANDARD.encode(idp.logout_request(&sp, "_lo_down", MEMBER)?);
    let answer = post_form(
        &app,
        &logout,
        &[("SAMLRequest", &request), ("RelayState", "relay")],
    )
    .await?;
    let (xml, relay_state) = answered(&answer)?;
    assert!(answers(&xml, "_lo_down", SAML_STATUS_RESPONDER), "{xml}");
    assert_eq!(relay_state.as_deref(), Some("relay"));
    assert_eq!(live_sessions(&app, MEMBER).await?, 1);

    app.store.simulate_session_revocation_outage(false);
    let request = STANDARD.encode(idp.logout_request(&sp, "_lo_up", MEMBER)?);
    let answer = post_form(&app, &logout, &[("SAMLRequest", &request)]).await?;
    assert!(answers(
        &answered(&answer)?.0,
        "_lo_up",
        SAML_STATUS_SUCCESS
    ));
    assert_eq!(live_sessions(&app, MEMBER).await?, 0);
    Ok(())
}

ou_auth::twin_tests!(
    only_a_provider_that_signs_out_takes_a_sign_out,
    a_message_that_cannot_be_read_ends_nothing,
    a_request_not_taken_is_answered_requester,
    a_request_with_no_id_to_answer_is_refused_with_a_page,
    only_a_response_that_confirms_our_sign_out_reaches_the_sign_in_page,
    a_request_whose_sessions_cannot_be_ended_is_answered_responder,
);
