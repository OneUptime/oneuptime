//! A SAML identity provider's own sign-out (`/idp-logout`), as Node's
//! `SamlSingleLogoutEndpoint` takes it: it ends the sessions of the person
//! it names that a sign-in through that provider gave, and nothing else.
use crate::f5_common;
use crate::f5_common::{user, App, TestResult, HOST, SECRET};
use aws_lc_rs::rsa::{KeyPair as RsaKeyPair, KeySize};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::router::{IdentityStore, SamlProviderConfig};
use ou_auth::saml::{
    cert_pem_to_raw_b64, GlobalSsoAttachment, SamlServiceProvider, SamlSigningKey,
    SAML2_ASSERTION_NS, SAML_BEARER_METHOD, SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS,
};
use ou_auth::xml_dsig::{build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem};
use ou_auth::{AuthConfig, HttpProtocol};
use serde_json::json;
use std::io::Read as _;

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
        self.response_with(sp, &format!("<saml:NameID>{email}</saml:NameID>"))
    }

    /// The same, the person named by `name_id`, the whole element.
    fn response_with(
        &self,
        sp: &SamlServiceProvider,
        name_id: &str,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let now = Utc::now();
        let (nb, noa, at) = (
            (now - Duration::seconds(30)).to_rfc3339(),
            (now + Duration::seconds(300)).to_rfc3339(),
            now.to_rfc3339(),
        );
        let assertion_id = format!("_a_{}", now.timestamp_nanos_opt().unwrap_or_default());
        let assertion = format!(
            r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="{assertion_id}" Version="2.0" IssueInstant="{at}"><saml:Issuer>{ISSUER}</saml:Issuer><saml:Subject>{name_id}<saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{noa}"/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{nb}" NotOnOrAfter="{noa}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AuthnStatement AuthnInstant="{at}" SessionIndex="_si_1"><saml:AuthnContext><saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></saml:AuthnContext></saml:AuthnStatement></saml:Assertion>"#,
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
        sign_out_url: Some(format!("{ISSUER}/slo")),
        sign_out_of_identity_provider: true,
        issuer_url: ISSUER.to_string(),
        public_certificate_pem: idp.cert.clone(),
        signature_method: None,
        digest_method: None,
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
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "admin@example.com").await?, 1);

    // Someone who did: the session this provider gave ends, the one their
    // password gave does not.
    let response = idp.response(&sp, "member@example.com")?;
    let acs = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let status = post_form(&app, &acs, &[("SAMLResponse", &STANDARD.encode(response))]).await?;
    assert_eq!(status, StatusCode::FOUND);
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
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 2);

    let ours = idp.logout_request(&sp, "_lo_ours", "member@example.com", Some("_si_1"))?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(ours))]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 1);

    // Nobody by that name: nothing to end.
    let nobody = idp.logout_request(&sp, "_lo_nobody", "nobody@example.com", None)?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(nobody))]).await?;
    assert_eq!(status, StatusCode::FOUND);
    Ok(())
}

fn provider(id: &str, owner_id: Option<&str>, idp: &Idp, teams: &[&str]) -> SamlProviderConfig {
    SamlProviderConfig {
        id: id.to_string(),
        owner_id: owner_id.map(str::to_string),
        name: format!("IdP {id}"),
        description: "An identity provider".to_string(),
        is_enabled: true,
        sign_on_url: format!("{ISSUER}/sso"),
        sign_out_url: Some(format!("{ISSUER}/slo")),
        sign_out_of_identity_provider: true,
        issuer_url: ISSUER.to_string(),
        public_certificate_pem: idp.cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: teams.iter().map(|t| t.to_string()).collect(),
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

fn saml_app(is_billing_enabled: bool) -> Result<App, Box<dyn std::error::Error>> {
    let mut config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    config.saml_signing_key = Some(SamlSigningKey::generate(HOST)?);
    config.is_billing_enabled = is_billing_enabled;
    App::with_config(config)
}

async fn saml_sign_ins_reach_each_outcome() -> TestResult {
    use ou_auth::router::{PrivateResourceConfig, PrivateResourceKind};
    const GLOBAL: &str = "8a3c7d9e-0f1b-4c2d-9e4f-5a6b7c8d9e01";
    const FULL: &str = "9b4d8e0f-1a2c-4d3e-8f5a-6b7c8d9e0f12";
    const FULL_SSO: &str = "0c5e9f1a-2b3d-4e4f-9a6b-7c8d9e0f1a23";
    const FULL_TEAM: &str = "1d6f0a2b-3c4e-4f5a-8b7c-8d9e0f1a2b34";
    const STATUS_PAGE: &str = "1d6f0a2b-3c4e-4f5a-8b7c-8d9e0f1a2b34";
    const STATUS_PAGE_SSO: &str = "2e7a1b3c-4d5f-4a6b-9c8d-9e0f1a2b3c45";
    let app = saml_app(false)?;
    let idp = Idp::new()?;

    // A global provider's browser sign-in, and its sign-out ending it.
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    let mut global = provider(GLOBAL, None, &idp, &[]);
    global.global_attachments = vec![GlobalSsoAttachment {
        project_id: PROJECT.to_string(),
        is_enabled: true,
        valid_team_ids: vec![TEAM.to_string()],
    }];
    app.store.seed_saml_provider(global);
    app.store
        .upsert_user(user("global@example.com", "Global-Password-1")?)
        .await?;
    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, GLOBAL);
    let response = STANDARD.encode(idp.response(&sp, "global@example.com")?);
    let acs = format!("/api/identity/global-idp-login/{GLOBAL}");
    let status = post_form(&app, &acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "global@example.com").await?, 1);
    let request = idp.logout_request(&sp, "_lo_global", "global@example.com", None)?;
    let logout = format!("/api/identity/global-idp-logout/{GLOBAL}");
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "global@example.com").await?, 0);

    // A member who agreed to the project's provider signs in with it: a
    // RelayState that asks for the mobile app but names no hand-off is a
    // browser's sign-in.
    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    let member = app
        .store
        .find_user_by_email("global@example.com")
        .await?
        .ok_or("member")?;
    app.store
        .grant_project_sso_consent(PROJECT, &member.id)
        .await?;
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let response = STANDARD.encode(idp.response(&sp, "global@example.com")?);
    let acs = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let fields = [
        ("SAMLResponse", response.as_str()),
        ("RelayState", "mobile"),
    ];
    let status = post_form(&app, &acs, &fields).await?;
    assert_eq!(status, StatusCode::FOUND);

    // A server that bills nobody holds nobody to a plan: the next newcomer joins a project that
    // has as many people as its row has seats.
    app.store
        .seed_project(FULL, vec![FULL_TEAM.to_string()], Some(1));
    app.store
        .seed_saml_provider(provider(FULL_SSO, Some(FULL), &idp, &[FULL_TEAM]));
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, FULL, FULL_SSO);
    let acs = format!("/api/identity/idp-login/{FULL}/{FULL_SSO}");
    let first = STANDARD.encode(idp.response(&sp, "first-seat@example.com")?);
    let status = post_form(&app, &acs, &[("SAMLResponse", &first)]).await?;
    assert_eq!(status, StatusCode::FOUND);
    let response = STANDARD.encode(idp.response(&sp, "newcomer@example.com")?);
    let status = post_form(&app, &acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::FOUND);

    // A status page's provider: refused while the status page is not set
    // up, then the person it names signs in with a code on its page.
    app.store
        .seed_saml_provider(provider(STATUS_PAGE_SSO, Some(STATUS_PAGE), &idp, &[]));
    let sp = SamlServiceProvider::for_status_page_sso(
        HttpProtocol::Https,
        HOST,
        STATUS_PAGE,
        STATUS_PAGE_SSO,
    );
    let acs = format!("/api/identity/status-page-idp-login/{STATUS_PAGE}/{STATUS_PAGE_SSO}");
    let response = STANDARD.encode(idp.response(&sp, "viewer@example.com")?);
    let status = post_form(&app, &acs, &[("SAMLResponse", &response)]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: STATUS_PAGE.to_string(),
        project_id: STATUS_PAGE.to_string(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://status.example.com/?page=1".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    let viewer = f5_common::private_user(
        PrivateResourceKind::StatusPage,
        STATUS_PAGE,
        "viewer@example.com",
        "Viewer-Password-1",
    )?;
    app.store.upsert_private_user(viewer).await?;
    let response = STANDARD.encode(idp.response(&sp, "viewer@example.com")?);
    let request = Request::builder()
        .method(Method::POST)
        .uri(&acs)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form(&[("SAMLResponse", &response)])))?;
    let (status, headers, _) = app.send(request).await?;
    assert_eq!(status, StatusCode::FOUND);
    let location = headers
        .get(header::LOCATION)
        .and_then(|l| l.to_str().ok())
        .unwrap_or_default();
    assert!(location.starts_with("https://status.example.com/?page=1&loginCode="));

    // On OneUptime's cloud, a master admin is asked to confirm by email,
    // and is sent nothing.
    let cloud = saml_app(true)?;
    cloud
        .store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    cloud
        .store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    let mut admin = user("boss@example.com", "Boss-Password-1")?;
    admin.is_master_admin = true;
    cloud.store.upsert_user(admin).await?;
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let response = STANDARD.encode(idp.response(&sp, "boss@example.com")?);
    let request = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"))
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form(&[("SAMLResponse", &response)])))?;
    let (status, _, body) = cloud.send(request).await?;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body)?;
    assert!(html.contains("Check your email."));
    assert!(!html.contains("confirmationToken"));
    Ok(())
}

/// Node's sign-out endpoint acts only for a provider that is on and is the
/// project's own in its path (`IdentityProviderSignOut.findSamlProviderThatSignsOut`),
/// as every other SAML route here holds it: a provider that is off, another
/// project's, or a project's under the global route is answered with the
/// page that says sign-out is not set up, and ends nothing.
async fn a_sign_out_is_taken_only_for_an_enabled_provider_of_its_own_project() -> TestResult {
    const OTHER_PROJECT: &str = "8a3c7d9e-0f1b-4c2d-be4f-5a6b7c8d9e0f";
    let app = saml_app(false)?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store
        .seed_project(OTHER_PROJECT, vec![TEAM.to_string()], Some(10));
    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let response = idp.response(&sp, "member@example.com")?;
    let acs = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let status = post_form(&app, &acs, &[("SAMLResponse", &STANDARD.encode(response))]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 1);

    // Each message is signed by the provider and names the address it is sent to.
    let elsewhere =
        SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, OTHER_PROJECT, PROVIDER);
    let global = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, PROVIDER);
    for (route, sp, id) in [
        (
            format!("/api/identity/idp-logout/{OTHER_PROJECT}/{PROVIDER}"),
            &elsewhere,
            "_lo_elsewhere",
        ),
        (
            format!("/api/identity/global-idp-logout/{PROVIDER}"),
            &global,
            "_lo_global",
        ),
    ] {
        let request = idp.logout_request(sp, id, "member@example.com", Some("_si_1"))?;
        let status = post_form(&app, &route, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
        assert_eq!(status, StatusCode::OK, "{route}");
    }
    assert_eq!(live_sessions(&app, "member@example.com").await?, 1);

    let logout = format!("/api/identity/idp-logout/{PROJECT}/{PROVIDER}");
    let mut off = provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]);
    off.is_enabled = false;
    app.store.seed_saml_provider(off);
    let request = idp.logout_request(&sp, "_lo_off", "member@example.com", Some("_si_1"))?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 1);

    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    let request = idp.logout_request(&sp, "_lo_on", "member@example.com", Some("_si_1"))?;
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 0);
    Ok(())
}

/// A provider may write its sign-out message in lines, with a line break at its end or without
/// the padding of its base64, as it may its answers (SAML Bindings 3.5.4).
async fn a_sign_out_is_read_however_its_base64_is_written() -> TestResult {
    let app = saml_app(false)?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let acs = format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}");
    let logout = format!("/api/identity/idp-logout/{PROJECT}/{PROVIDER}");
    let in_lines = |text: &str| {
        let lines: Vec<String> = text
            .as_bytes()
            .chunks(76)
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .collect();
        lines.join("\r\n")
    };
    let ways: [&dyn Fn(&str) -> String; 3] = [&in_lines, &|text| format!("{text}\n"), &|text| {
        text.trim_end_matches('=').to_string()
    }];
    for (number, way) in ways.into_iter().enumerate() {
        let response = STANDARD.encode(idp.response(&sp, "member@example.com")?);
        let status = post_form(&app, &acs, &[("SAMLResponse", &response)]).await?;
        assert_eq!(status, StatusCode::FOUND);
        assert_eq!(live_sessions(&app, "member@example.com").await?, 1);
        let id = format!("_lo_way_{number}");
        let mut request = idp.logout_request(&sp, &id, "member@example.com", Some("_si_1"))?;
        // A line break behind the document makes it a length that base64 pads.
        while request.len() % 3 != 1 {
            request.push('\n');
        }
        let message = way(&STANDARD.encode(request));
        let status = post_form(&app, &logout, &[("SAMLRequest", &message)]).await?;
        assert_eq!(status, StatusCode::FOUND, "{number}");
        assert_eq!(live_sessions(&app, "member@example.com").await?, 0);
    }
    Ok(())
}

/// The `<LogoutRequest>` a browser is sent to the provider with when it signs out holding
/// `cookies`.
async fn signs_out_with(app: &App, cookies: &str) -> Result<String, Box<dyn std::error::Error>> {
    let (status, _, answer) = app
        .post("/api/identity/logout", json!({}), &[("cookie", cookies)])
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let url = answer["identityProviderSignOutUrl"].as_str();
    let url = url::Url::parse(url.ok_or("no address to sign out at")?)?;
    let (_, request) = url
        .query_pairs()
        .find(|(name, _)| name == "SAMLRequest")
        .ok_or("no request")?;
    let request = STANDARD.decode(request.as_bytes())?;
    let mut xml = String::new();
    flate2::read::DeflateDecoder::new(request.as_slice()).read_to_string(&mut xml)?;
    Ok(xml)
}

/// A provider finds the person by the whole name it gave them: its text, its format and both
/// qualifiers (#17222). So does one of a project's as one of the server's.
async fn a_sign_out_names_the_person_as_their_provider_did() -> TestResult {
    const GLOBAL: &str = "8a3c7d9e-0f1b-4c2d-9e4f-5a6b7c8d9e01";
    let app = saml_app(false)?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    app.store.seed_saml_provider(SamlProviderConfig {
        global_attachments: vec![GlobalSsoAttachment {
            project_id: PROJECT.to_string(),
            is_enabled: true,
            valid_team_ids: vec![TEAM.to_string()],
        }],
        ..provider(GLOBAL, None, &idp, &[])
    });
    let format = "urn:oasis:names:tc:SAML:1.1:nameid-format:emailAddress";
    let names = [
        "<saml:NameID>ann@example.com</saml:NameID>".to_string(),
        format!(r#"<saml:NameID Format="{format}">ann@example.com</saml:NameID>"#),
        format!(
            r#"<saml:NameID Format="{format}" NameQualifier="https://idp.example.com/?a=1&amp;b=2" SPNameQualifier="http://oneuptime.test">ann@example.com</saml:NameID>"#
        ),
    ];
    let project =
        SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let global = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, GLOBAL);
    for (sp, callback) in [
        (&project, format!("idp-login/{PROJECT}/{PROVIDER}")),
        (&global, format!("global-idp-login/{GLOBAL}")),
    ] {
        for name in &names {
            let response = STANDARD.encode(idp.response_with(sp, name)?);
            let request = Request::builder()
                .method(Method::POST)
                .uri(format!("/api/identity/{callback}"))
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form(&[("SAMLResponse", &response)])))?;
            let (status, headers, _) = app.send(request).await?;
            assert_eq!(status, StatusCode::FOUND, "{callback}");
            let sent = signs_out_with(&app, &f5_common::cookies_of(&headers)).await?;
            assert!(sent.contains(name.as_str()), "{name}\n{sent}");
            assert!(sent.contains("<samlp:SessionIndex>_si_1</samlp:SessionIndex>"));
        }
    }
    Ok(())
}

/// A blocked project's provider signs nobody in, but everybody out as before: whoever signs out of
/// OneUptime is sent to it, and its own sign-out ends the sessions it gave.
async fn a_blocked_projects_provider_signs_its_people_out_as_before() -> TestResult {
    let app = saml_app(false)?;
    let idp = Idp::new()?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], Some(10));
    app.store
        .seed_saml_provider(provider(PROVIDER, Some(PROJECT), &idp, &[TEAM]));
    let sp = SamlServiceProvider::for_project_sso(HttpProtocol::Https, HOST, PROJECT, PROVIDER);
    let signs_in = async || {
        let response = STANDARD.encode(idp.response(&sp, "member@example.com")?);
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/identity/idp-login/{PROJECT}/{PROVIDER}"))
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from(form(&[("SAMLResponse", &response)])))?;
        app.send(request).await
    };
    let (_, first, _) = signs_in().await?;
    signs_in().await?;

    app.store.set_project_blocked(PROJECT, true);
    assert_eq!(signs_in().await?.0, StatusCode::BAD_REQUEST);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 2);
    let sent = signs_out_with(&app, &f5_common::cookies_of(&first)).await?;
    assert!(sent.contains("member@example.com"), "{sent}");
    assert_eq!(live_sessions(&app, "member@example.com").await?, 1);

    let request = idp.logout_request(&sp, "_lo_blocked", "member@example.com", Some("_si_1"))?;
    let logout = format!("/api/identity/idp-logout/{PROJECT}/{PROVIDER}");
    let status = post_form(&app, &logout, &[("SAMLRequest", &STANDARD.encode(request))]).await?;
    assert_eq!(status, StatusCode::FOUND);
    assert_eq!(live_sessions(&app, "member@example.com").await?, 0);
    Ok(())
}

ou_auth::twin_tests!(
    a_blocked_projects_provider_signs_its_people_out_as_before,
    a_sign_out_names_the_person_as_their_provider_did,
    a_providers_sign_out_ends_only_the_sessions_it_gave,
    saml_sign_ins_reach_each_outcome,
    a_sign_out_is_taken_only_for_an_enabled_provider_of_its_own_project,
    a_sign_out_is_read_however_its_base64_is_written,
);
