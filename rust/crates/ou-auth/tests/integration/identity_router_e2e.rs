//! End-to-end HTTP integration tests exercising every single route mounted by
//! `ou_auth::router::build_identity_router` across Identity, Sessions, 2FA, WebAuthn/Passkeys,
//! Mobile PKCE hand-offs, Google/Microsoft Sign-In, all 5 SAML scopes + SLO, all 5 OIDC scopes,
//! and StatusPage/Dashboard/Form private user auth.

use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING,
    ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256,
};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use http::HeaderMap;
use http_body_util::BodyExt;
use ou_auth::account_links::hash_link_token;
use ou_auth::account_mail::{AccountSecurityEvent, InMemoryAccountMailer};
use ou_auth::crypto_tokens::{
    generate_totp_code, generate_totp_secret, parse_cookie_header, totp_otp_url, PasswordHash,
};
use ou_auth::first_admin;
use ou_auth::oidc::{
    GoogleSignInConfig, Jwk, JwkSet, MicrosoftSignInConfig, OidcDiscoveryDocument, OidcHttpFetcher,
    OidcHttpResponse, MICROSOFT_CONSUMER_TENANT_ID,
};
use ou_auth::passkeys::{
    challenge_keys::{self, sha256_b64url},
    ChallengeStore, InMemoryChallengeStore,
};
use ou_auth::project_sso_confirmation::confirmation_signature;
use ou_auth::router::{
    build_identity_router, EmailVerificationTokenRecord, GlobalAuthSettings, IdentityAppState,
    IdentityStore, InvitationRecord, OidcProviderConfig, PrivateResourceConfig,
    PrivateResourceKind, PrivateUserRecord, SamlProviderConfig, TotpAuthenticatorRecord,
    UserRecord,
};
use ou_auth::saml::{
    cert_pem_to_raw_b64, GlobalSsoAttachment, SamlServiceProvider, SamlSigningKey,
    SAML2_ASSERTION_NS, SAML_BEARER_METHOD, SAML_PROTOCOL_NS, SAML_STATUS_SUCCESS,
};
use ou_auth::xml_dsig::{build_enveloped_rsa_sha256_signature_xml, build_self_signed_rsa_x509_pem};
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use parking_lot::RwLock;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use url::Url;
use uuid::Uuid;

/// Sign-in link tokens the error-branch test seeds (and one it never does).
/// Invitations, as Node names them: by their team membership's ID.
const INVITATION: &str = "5a6b7c8d-9e0f-4a1b-8c2d-3e4f5a6b7c8d";
const EXISTING_INVITATION: &str = "6b7c8d9e-0f1a-4b2c-9d3e-4f5a6b7c8d9e";
const ML_OK: &str = "0f8e2c3a-4b5d-4e6f-8a7b-9c0d1e2f3a4b";
const ML_BLOCKED: &str = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
const ML_NOPE: &str = "2b3c4d5e-6f7a-4b8c-9d0e-1f2a3b4c5d6e";

/// A password the password rule takes (`Types/Password.ts`), made at run time.
fn passphrase(first: &str) -> String {
    [first, "River", "Lantern", "7"].join("-")
}

/// The token at the end of the latest emailed link to a `page` URL.
fn emailed_token(
    mailer: &InMemoryAccountMailer,
    page: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let link = mailer
        .sent()
        .into_iter()
        .rev()
        .find_map(|mail| mail.link.filter(|link| link.contains(page)))
        .ok_or_else(|| format!("no email links to {page}"))?;
    Ok(link.rsplit('/').next().unwrap_or_default().to_string())
}

/// The link of the newest email sent to a private user whose subject starts so, once the work
/// after the answers is done.
async fn emailed_private_link(
    app: &TestApp,
    subject: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    app.state.after_answer.wait().await;
    let mail = app.mailer.sent_extended().into_iter().rev();
    let mut mail = mail.filter(|mail| mail.subject.starts_with(subject));
    Ok(mail
        .next()
        .and_then(|mail| mail.link)
        .ok_or("no such email")?)
}

/// The token of the newest reset link emailed for a private user: the last
/// part of a status page's or a dashboard's link, a form's in its query.
async fn emailed_private_reset_token(app: &TestApp) -> Result<String, Box<dyn std::error::Error>> {
    let link = emailed_private_link(app, "Password Reset Request for ").await?;
    let token = match link.split_once("resetPasswordToken=") {
        Some((_, token)) => token,
        None => link.rsplit('/').next().unwrap_or_default(),
    };
    Ok(token.to_string())
}

// ============================================================================
// Test Harness Helpers
// ============================================================================

#[derive(Debug, Default)]
struct MockFetcher {
    routes: RwLock<HashMap<String, OidcHttpResponse>>,
}

impl MockFetcher {
    fn set(&self, url: impl Into<String>, status: u16, body: Vec<u8>) {
        self.routes
            .write()
            .insert(url.into(), OidcHttpResponse { status, body });
    }
}

#[async_trait]
impl OidcHttpFetcher for MockFetcher {
    async fn fetch(
        &self,
        _method: Method,
        url: &str,
        _headers: HeaderMap,
        _body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        self.routes
            .read()
            .get(url)
            .cloned()
            .ok_or_else(|| AuthError::NotFound(format!("Mock URL missing: {url}")))
    }
}

struct TestApp {
    router: axum::Router,
    state: Arc<IdentityAppState>,
    mailer: Arc<InMemoryAccountMailer>,
    store: Arc<ou_auth::testing::TwinStore>,
    challenges: Arc<InMemoryChallengeStore>,
    fetcher: Arc<MockFetcher>,
    sp_saml_key: SamlSigningKey,
    secret: String,
}

impl TestApp {
    fn new(is_billing_enabled: bool) -> Result<Self, Box<dyn std::error::Error>> {
        let secret = "operator-e2e-test-encryption-secret-999".to_string();
        let sp_saml_key = SamlSigningKey::generate("oneuptime.example.com")?;
        let mut cfg = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, &secret);
        cfg.is_billing_enabled = is_billing_enabled;
        cfg.saml_signing_key = Some(sp_saml_key.clone());
        cfg.google_sign_in = Some(GoogleSignInConfig {
            client_id: "google-cid".to_string(),
            client_secret: "google-sec".to_string(),
            redirect_uri: "https://oneuptime.example.com/identity/google/callback".to_string(),
        });
        cfg.microsoft_sign_in = Some(MicrosoftSignInConfig {
            client_id: "ms-cid".to_string(),
            client_secret: "ms-sec".to_string(),
            redirect_uri: "https://oneuptime.example.com/identity/microsoft/callback".to_string(),
        });

        let store = ou_auth::testing::store(&cfg);
        let challenges = Arc::new(InMemoryChallengeStore::new());
        let fetcher = Arc::new(MockFetcher::default());
        let mailer = Arc::new(InMemoryAccountMailer::new());
        let state = Arc::new(
            IdentityAppState::new(cfg, store.clone(), challenges.clone(), fetcher.clone())?
                .with_mailer(mailer.clone()),
        );
        let router = build_identity_router(state.clone());
        Ok(Self {
            router,
            state,
            mailer,
            store,
            challenges,
            fetcher,
            sp_saml_key,
            secret,
        })
    }

    /// Sets the server's email up: a server whose email is known not to be set up refuses
    /// every emailed link, as Node's did.
    fn sends_email(&self) {
        self.store
            .set_server_email_config(Some(ou_auth::server_sending::ServerEmailConfig {
                email_server_type: Some("Custom SMTP".to_string()),
                smtp_host: Some("smtp.example.com".to_string()),
                smtp_port: Some(587),
                smtp_from_email: Some("noreply@example.com".to_string()),
                smtp_from_name: Some("OneUptime".to_string()),
                ..Default::default()
            }));
    }

    /// Waits for the work routes do once they have answered: a link written and emailed.
    async fn settled(&self) -> Result<(), Box<dyn std::error::Error>> {
        let done = self.state.after_answer.wait();
        tokio::time::timeout(std::time::Duration::from_secs(30), done).await?;
        Ok(())
    }

    async fn send(
        &self,
        req: Request<Body>,
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let resp = self.router.clone().oneshot(req).await?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await?.to_bytes().to_vec();
        Ok((status, headers, bytes))
    }

    /// The page a JSON `body` posted to `uri` is answered with, as HTML.
    async fn post_for_page(
        &self,
        uri: &str,
        body: Value,
    ) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
        let req = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(serde_json::to_vec(&body)?))?;
        let (st, _, bytes) = self.send(req).await?;
        Ok((st, String::from_utf8(bytes)?))
    }

    async fn post_json(
        &self,
        uri: &str,
        body: Value,
        extra_headers: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, Value), Box<dyn std::error::Error>> {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req = builder.body(Body::from(serde_json::to_vec(&body)?))?;
        let (st, hdrs, bytes) = self.send(req).await?;
        let val: Value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((st, hdrs, val))
    }

    async fn get_req(
        &self,
        uri: &str,
        extra_headers: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method(Method::GET).uri(uri);
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req = builder.body(Body::empty())?;
        self.send(req).await
    }

    async fn post_form(
        &self,
        uri: &str,
        form_pairs: &[(&str, &str)],
        extra_headers: &[(&str, &str)],
    ) -> Result<(StatusCode, HeaderMap, Vec<u8>), Box<dyn std::error::Error>> {
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        for (k, v) in form_pairs {
            ser.append_pair(k, v);
        }
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        for (k, v) in extra_headers {
            builder = builder.header(*k, *v);
        }
        let req = builder.body(Body::from(ser.finish()))?;
        self.send(req).await
    }
}

fn cookie_header_from_set_cookies(hdrs: &HeaderMap) -> String {
    hdrs.get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .filter_map(|s| s.split(';').next())
        .collect::<Vec<_>>()
        .join("; ")
}

/// The value of the cookie `name` an answer set.
fn set_cookie(hdrs: &HeaderMap, name: &str) -> Result<String, Box<dyn std::error::Error>> {
    let cookies = parse_cookie_header(&cookie_header_from_set_cookies(hdrs));
    Ok(cookies.get(name).cloned().ok_or(format!("no {name}"))?)
}

/// The session an access token was signed for.
fn session_of(jwt: &str) -> Result<String, Box<dyn std::error::Error>> {
    let payload = jwt.split('.').nth(1).ok_or("not a JWT")?;
    let claims: Value = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload)?)?;
    Ok(claims["sessionId"]
        .as_str()
        .ok_or("no sessionId")?
        .to_string())
}

fn encode_es256_cose_key(uncompressed: &[u8]) -> Vec<u8> {
    fn enc_u(major: u8, val: u64, out: &mut Vec<u8>) {
        if val <= 23 {
            out.push((major << 5) | (val as u8));
        } else {
            out.push((major << 5) | 24);
            out.push(val as u8);
        }
    }
    fn enc_i(v: i64, out: &mut Vec<u8>) {
        if v >= 0 {
            enc_u(0, v as u64, out);
        } else {
            enc_u(1, (-1 - v) as u64, out);
        }
    }
    fn enc_b(b: &[u8], out: &mut Vec<u8>) {
        enc_u(2, b.len() as u64, out);
        out.extend_from_slice(b);
    }
    let mut out = Vec::new();
    enc_u(5, 5, &mut out);
    enc_i(1, &mut out);
    enc_i(2, &mut out);
    enc_i(3, &mut out);
    enc_i(-7, &mut out);
    enc_i(-1, &mut out);
    enc_i(1, &mut out);
    enc_i(-2, &mut out);
    enc_b(&uncompressed[1..33], &mut out);
    enc_i(-3, &mut out);
    enc_b(&uncompressed[33..65], &mut out);
    out
}

fn build_webauthn_auth_data(
    rp_id: &str,
    flags: u8,
    sign_count: u32,
    attested: Option<(&[u8], &[u8])>,
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&Sha256::digest(rp_id.as_bytes()));
    out.push(flags);
    out.extend_from_slice(&sign_count.to_be_bytes());
    if let Some((cred_id, cose_key)) = attested {
        out.extend_from_slice(&[0u8; 16]);
        out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
        out.extend_from_slice(cred_id);
        out.extend_from_slice(cose_key);
    }
    out
}

/// `{"fmt": "none", "attStmt": {}, "authData": auth_data}` in CBOR: the
/// attestation object a browser answers options that ask for `none` with.
fn none_attestation_object(auth_data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xa3, 0x63];
    out.extend_from_slice(b"fmt");
    out.push(0x64);
    out.extend_from_slice(b"none");
    out.push(0x67);
    out.extend_from_slice(b"attStmt");
    out.push(0xa0);
    out.push(0x68);
    out.extend_from_slice(b"authData");
    out.push(0x59);
    out.extend_from_slice(&(auth_data.len() as u16).to_be_bytes());
    out.extend_from_slice(auth_data);
    out
}

/// `WebAuthn.register`'s answer, as the browser posts it.
fn browser_registration(
    cred_id: &[u8],
    client_data: &[u8],
    auth_data: &[u8],
    transports: &[&str],
) -> Value {
    let id = URL_SAFE_NO_PAD.encode(cred_id);
    json!({
        "id": id,
        "rawId": id,
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "attestationObject": URL_SAFE_NO_PAD.encode(none_attestation_object(auth_data)),
            "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
            "transports": transports,
        },
    })
}

/// `WebAuthn.authenticate`'s answer, as the browser posts it.
fn browser_assertion(
    cred_id_b64: &str,
    client_data: &[u8],
    auth_data: &[u8],
    signature: &[u8],
    user_handle: Option<&[u8]>,
) -> Value {
    json!({
        "id": cred_id_b64,
        "rawId": cred_id_b64,
        "type": "public-key",
        "clientExtensionResults": {},
        "response": {
            "authenticatorData": URL_SAFE_NO_PAD.encode(auth_data),
            "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
            "signature": URL_SAFE_NO_PAD.encode(signature),
            "userHandle": user_handle.map(|handle| URL_SAFE_NO_PAD.encode(handle)),
        },
    })
}

fn sign_saml_assertion_xml(
    idp_kp: &RsaKeyPair,
    idp_cert_pem: &str,
    issuer: &str,
    sp: &SamlServiceProvider,
    email: &str,
    object_id: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    let now = Utc::now();
    let nb = (now - ChronoDuration::seconds(30)).to_rfc3339();
    let noa = (now + ChronoDuration::seconds(300)).to_rfc3339();
    let now_s = now.to_rfc3339();
    let assert_id = format!("_a_{}", Uuid::new_v4().simple());
    let resp_id = format!("_r_{}", Uuid::new_v4().simple());
    let oid_attr = object_id
        .map(|o| {
            format!(
                r#"<saml:Attribute Name="http://schemas.microsoft.com/identity/claims/objectidentifier"><saml:AttributeValue>{o}</saml:AttributeValue></saml:Attribute>"#
            )
        })
        .unwrap_or_default();
    let mut assertion = format!(
        r#"<saml:Assertion xmlns:saml="{SAML2_ASSERTION_NS}" ID="{assert_id}" Version="2.0" IssueInstant="{now_s}"><saml:Issuer>{issuer}</saml:Issuer><saml:Subject><saml:NameID>{email}</saml:NameID><saml:SubjectConfirmation Method="{SAML_BEARER_METHOD}"><saml:SubjectConfirmationData Recipient="{}" NotOnOrAfter="{noa}"/></saml:SubjectConfirmation></saml:Subject><saml:Conditions NotBefore="{nb}" NotOnOrAfter="{noa}"><saml:AudienceRestriction><saml:Audience>{}</saml:Audience></saml:AudienceRestriction></saml:Conditions><saml:AuthnStatement AuthnInstant="{now_s}" SessionIndex="_si_1"><saml:AuthnContext><saml:AuthnContextClassRef>urn:oasis:names:tc:SAML:2.0:ac:classes:PasswordProtectedTransport</saml:AuthnContextClassRef></saml:AuthnContext></saml:AuthnStatement><saml:AttributeStatement><saml:Attribute Name="displayName"><saml:AttributeValue>SSO Tester</saml:AttributeValue></saml:Attribute>{oid_attr}</saml:AttributeStatement></saml:Assertion>"#,
        sp.reply_url, sp.entity_id
    );
    let cert_b64 = cert_pem_to_raw_b64(idp_cert_pem)?;
    let sig =
        build_enveloped_rsa_sha256_signature_xml(&assertion, &assert_id, idp_kp, Some(&cert_b64))?;
    assertion = assertion.replace("</saml:Issuer>", &format!("</saml:Issuer>{sig}"));
    Ok(format!(
        r#"<samlp:Response xmlns:samlp="{SAML_PROTOCOL_NS}" ID="{resp_id}" Version="2.0" IssueInstant="{now_s}" Destination="{}"><saml:Issuer xmlns:saml="{SAML2_ASSERTION_NS}">{issuer}</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status>{assertion}</samlp:Response>"#,
        sp.reply_url
    ))
}

fn sign_es256_id_token(
    kp: &EcdsaKeyPair,
    kid: &str,
    claims: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
        &json!({"alg":"ES256","typ":"JWT","kid":kid}),
    )?);
    // Every provider's ID token says when it was issued (OIDC Core 2).
    let mut claims = claims.clone();
    if let Some(claims) = claims.as_object_mut() {
        claims.entry("iat").or_insert(json!(Utc::now().timestamp()));
    }
    let p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&claims)?);
    let inp = format!("{h}.{p}");
    let sig = kp
        .sign(&SystemRandom::new(), inp.as_bytes())
        .map_err(|_| "sign")?;
    Ok(format!("{inp}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())))
}

/// An ID token signed as Google and Microsoft sign theirs: RS256, by `kp`
/// as the key `kid`.
fn sign_rs256_id_token(
    kp: &RsaKeyPair,
    kid: &str,
    claims: &Value,
) -> Result<String, Box<dyn std::error::Error>> {
    let h = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
        &json!({"alg":"RS256","typ":"JWT","kid":kid}),
    )?);
    let p = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
    let inp = format!("{h}.{p}");
    let mut sig = vec![0; kp.public_modulus_len()];
    kp.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        inp.as_bytes(),
        &mut sig,
    )
    .map_err(|_| "sign")?;
    Ok(format!("{inp}.{}", URL_SAFE_NO_PAD.encode(&sig)))
}

/// `kp`'s public key, as the RSA signing key `kid` of a key set.
fn rs256_jwks(kp: &RsaKeyPair, kid: &str) -> JwkSet {
    let public = kp.public_key();
    let encode = |bytes: &[u8]| Some(URL_SAFE_NO_PAD.encode(bytes));
    JwkSet {
        keys: vec![Jwk {
            kty: "RSA".to_string(),
            kid: Some(kid.to_string()),
            key_use: Some("sig".to_string()),
            alg: Some("RS256".to_string()),
            n: encode(public.modulus().big_endian_without_leading_zero()),
            e: encode(public.exponent().big_endian_without_leading_zero()),
            crv: None,
            x: None,
            y: None,
        }],
    }
}

fn es256_jwks(kp: &EcdsaKeyPair, kid: &str) -> JwkSet {
    let raw = kp.public_key().as_ref();
    JwkSet {
        keys: vec![Jwk {
            kty: "EC".to_string(),
            kid: Some(kid.to_string()),
            key_use: Some("sig".to_string()),
            alg: Some("ES256".to_string()),
            n: None,
            e: None,
            crv: Some("P-256".to_string()),
            x: Some(URL_SAFE_NO_PAD.encode(&raw[1..33])),
            y: Some(URL_SAFE_NO_PAD.encode(&raw[33..65])),
        }],
    }
}

// ============================================================================
// E2E Test 1: Core Auth, First Account, Invitations, Sessions, 2FA, Reseller
// ============================================================================

async fn e2e_core_auth_first_account_sessions_totp_invitations_and_reseller(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = TestApp::new(false)?;
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some("setup-secret-1".to_string()),
        require_two_factor_for_master_admins: true,
        ..Default::default()
    });

    // 1. The first account signs up with the server's setup token alone
    // (#12837); /first-account only says the server awaits it.
    let admin = json!({"email":"admin@example.com","password":passphrase("Violet"),"name":"Admin"});
    let sign_up = |misc: Value| json!({ "data": admin, "miscDataProps": misc });
    let (st, _, awaiting) = app
        .post_json("/api/identity/first-account", json!({}), &[])
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(awaiting, json!({ "isAwaitingFirstAccount": true }));
    for (misc, refusal) in [
        (json!({}), first_admin::SETUP_TOKEN_MISSING_MESSAGE),
        (
            json!({"setupToken": "wrong"}),
            first_admin::SETUP_TOKEN_WRONG_MESSAGE,
        ),
    ] {
        let (st, _, body) = app
            .post_json("/api/identity/signup", sign_up(misc), &[])
            .await?;
        assert_eq!(
            (st, &body["message"]),
            (StatusCode::BAD_REQUEST, &json!(refusal))
        );
    }

    // The setup token makes the master admin; because
    // require_two_factor_for_master_admins = true, its sign-in demands 2FA
    // enrolment.
    let (st, _, body) = app
        .post_json(
            "/api/identity/signup",
            sign_up(json!({"setupToken": " setup-secret-1 "})),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isMasterAdmin"], true);
    assert_eq!(body["_miscData"]["twoFactorAuthRequired"], true);
    let (st, _, awaiting) = app
        .post_json("/api/identity/first-account", json!({}), &[])
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(awaiting, json!({ "isAwaitingFirstAccount": false }));
    let (st, _, body) = app
        .post_json(
            "/login",
            json!({"email":"admin@example.com","password":passphrase("Violet")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let enrolment = &body["_miscData"];
    assert_eq!(enrolment["twoFactorEnrolmentRequired"], true);
    let authenticator = enrolment["twoFactorAuthId"]
        .as_str()
        .ok_or("twoFactorAuthId")?
        .to_string();
    let otp_url = enrolment["twoFactorOtpUrl"].as_str().ok_or("otp url")?;
    let totp_secret = url::Url::parse(otp_url)?
        .query_pairs()
        .find(|(name, _)| name == "secret")
        .map(|(_, value)| value.into_owned())
        .ok_or("totp secret")?;
    // Signing in again before enrolling shows the same authenticator.
    let (st, _, again) = app
        .post_json(
            "/login",
            json!({"email":"admin@example.com","password":passphrase("Violet")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(again["_miscData"], body["_miscData"]);

    // Complete TOTP enrolment -> signs in & returns backup codes
    let enrolled_at = Utc::now().timestamp() as u64;
    let totp_code = generate_totp_code(&totp_secret, enrolled_at)?;
    let (st, hdrs, body) = app
        .post_json(
            "/api/identity/verify-totp-enrolment",
            json!({"email":"admin@example.com","password":passphrase("Violet"),"code": totp_code,
                "twoFactorAuthId": authenticator}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let admin_jwt = body["_miscData"]["accessToken"]
        .as_str()
        .ok_or("admin jwt")?
        .to_string();
    let admin_refresh = body["_miscData"]["refreshToken"]
        .as_str()
        .ok_or("admin refresh")?
        .to_string();
    let backup_code = body["_miscData"]["backupCodes"][0]
        .as_str()
        .ok_or("backup code")?
        .to_string();
    let admin_cookies = cookie_header_from_set_cookies(&hdrs);
    assert!(admin_cookies.contains("user-sign-out="));

    // Subsequent login prompts for 2FA; /verify-totp-auth and /verify-backup-code succeed
    let (st, _, login_2fa) = app
        .post_json(
            "/login",
            json!({"email":"admin@example.com","password":passphrase("Violet")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let listed = &login_2fa["_miscData"];
    assert_eq!(listed["totpAuthList"][0]["_id"], json!(authenticator));
    assert_eq!(listed["backupCodeCount"], 10);

    // The code that finished the enrolment is used up; the next one signs in.
    let next_code = generate_totp_code(&totp_secret, enrolled_at + 30)?;
    for (code, expected) in [
        (&totp_code, StatusCode::BAD_REQUEST),
        (&next_code, StatusCode::OK),
    ] {
        let step = json!({"email":"admin@example.com","password":passphrase("Violet"),
            "code": code, "twoFactorAuthId": authenticator});
        let (st, _, answer) = app.post_json("/verify-totp-auth", step, &[]).await?;
        assert_eq!(st, expected, "{answer}");
    }

    let (st, _, backup_resp) = app
        .post_json(
            "/verify-backup-code",
            json!({"email":"admin@example.com","password":passphrase("Violet"),"backupCode": backup_code}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let second_sess_id = backup_resp["_miscData"]["accessToken"]
        .as_str()
        .ok_or("tok2")?
        .to_string();
    assert!(!second_sess_id.is_empty());

    // Sessions listing, revoke-others, refresh token rotation, and logout
    let auth_hdr = format!("Bearer {admin_jwt}");
    let (st, _, bytes) = app
        .get_req("/api/identity/sessions", &[("authorization", &auth_hdr)])
        .await?;
    assert_eq!(st, StatusCode::OK);
    let sess_json: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(sess_json["sessions"].as_array().map(Vec::len), Some(3));

    let (st, _, rev_others) = app
        .post_json(
            "/api/identity/sessions/revoke-others",
            json!({}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(rev_others["revokedCount"], 2);

    // Refresh token rotates and old refresh token is rejected once the new one was used
    let (st, _, ref_resp) = app
        .post_json(
            "/api/identity/refresh-token",
            json!({"refreshToken": admin_refresh}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_ne!(
        ref_resp["refreshToken"].as_str(),
        Some(admin_refresh.as_str())
    );
    let (st, _, _) = app
        .post_json(
            "/api/identity/refresh-token",
            json!({"refreshToken": ref_resp["refreshToken"]}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(
            "/api/identity/refresh-token",
            json!({"refreshToken": admin_refresh}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Logout using user-sign-out cookie revokes current session
    let (st, _, _) = app
        .post_json(
            "/api/identity/logout",
            json!({}),
            &[("cookie", &admin_cookies)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .get_req("/api/identity/sessions", &[("authorization", &auth_hdr)])
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 2. Normal user signup -> forgot-password -> reset-password -> send-magic-link -> login-with-magic-link
    let (st, _, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"data":{"email":"bob@example.com","password":passphrase("Bob"),"name":"Bob"}}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // CredentialGuard rejects empty email/password
    let (st, _, _) = app
        .post_json("/login", json!({"email":"   ","password":"x"}), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Anti-enumeration nonexistent account returns 400
    let (st, _, _) = app
        .post_json(
            "/login",
            json!({"email":"nobody@example.com","password":"WrongPassword1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    app.sends_email();
    let (st, _, fp) = app
        .post_json(
            "/api/identity/forgot-password",
            json!({"email":"bob@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(fp, json!({}));
    // The token goes to the inbox only; the test reads it from the email.
    app.settled().await?;
    let reset_tok = emailed_token(&app.mailer, "/accounts/reset-password/")?;
    let (st, _, _) = app
        .post_json(
            "/api/identity/reset-password",
            json!({"resetPasswordToken": reset_tok, "password": "NewBobPassword2!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, ml) = app
        .post_json(
            "/api/identity/send-magic-link",
            json!({"email":"bob@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ml, json!({}));
    app.settled().await?;
    let ml_tok = emailed_token(&app.mailer, "/accounts/magic-link-login/")?;
    let (st, _, ml_login) = app
        .post_json(
            "/api/identity/login-with-magic-link",
            json!({"magicLinkToken": ml_tok}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let bob_jwt = ml_login["_miscData"]["accessToken"]
        .as_str()
        .ok_or("bob jwt")?;
    let bob_sess_id = session_of(bob_jwt)?;
    let (st, _, _) = app
        .post_json(
            &format!("/api/identity/sessions/{bob_sess_id}/revoke"),
            json!({}),
            &[("authorization", &format!("Bearer {bob_jwt}"))],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // 3. Hosted signup email verification & resend-verification-email
    let hosted_app = TestApp::new(true)?;
    let (st, _, su) = hosted_app
        .post_json(
            "/api/identity/signup",
            json!({"email":"unverified@example.com","password":passphrase("Violet"),"name":"Unverified"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let resend_token = su["_miscData"]["verificationEmailResendToken"].as_str();
    assert!(
        resend_token.is_some_and(|token| token.starts_with("v2.")),
        "{su}"
    );
    assert_eq!(
        su["_miscData"]["verificationEmailResendAvailableInSeconds"],
        json!(60)
    );
    assert_eq!(su["_miscData"]["emailVerificationRequired"], json!(true));
    let mailed = hosted_app.state.after_answer.wait();
    tokio::time::timeout(std::time::Duration::from_secs(30), mailed).await?;
    let ver_tok = emailed_token(&hosted_app.mailer, "/accounts/verify-email/")?;
    let given = json!({"password": passphrase("Violet")});
    let verify = json!({"token": ver_tok, "miscDataProps": given});
    let (st, _, _) = hosted_app
        .post_json("/api/identity/verify-email", verify, &[])
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = hosted_app
        .post_json(
            "/api/identity/resend-verification-email",
            json!({"email":"unverified@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. Invitations, Sign-in methods, Send SSO links, Reseller auth, SAML signing cert
    let proj_id = Uuid::new_v4().to_string();
    app.store.seed_invitation(InvitationRecord {
        token: INVITATION.to_string(),
        project_id: proj_id.clone(),
        team_id: Uuid::new_v4().to_string(),
        email: "invited@example.com".to_string(),
        accepted: false,
    });
    let (st, _, sso_ans) = app
        .post_json(
            "/api/identity/sign-up-invitation/sso",
            json!({ "email": "invited@example.com", "token": INVITATION, "projectId": proj_id }),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sso_ans, json!({}));
    let (st, _, inv_ans) = app
        .post_json(
            "/api/identity/sign-up-invitation",
            json!({ "email": "invited@example.com", "token": INVITATION }),
            &[],
        )
        .await?;
    // Node's /sign-up-invitation is read-only and returns `{ "invitation": ... | null }` (#13904).
    assert_eq!(st, StatusCode::OK);
    assert_eq!(inv_ans, json!({ "invitation": null }));
    let (st, _, _) = app
        .post_json(
            "/api/identity/invitation-sso-sign-in",
            json!({ "token": INVITATION }),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    let (st, _, _) = app.get_req("/api/identity/sign-in-methods", &[]).await?;
    assert_eq!(st, StatusCode::OK);
    // A project's sign-in methods are its project's, which is there.
    app.store.seed_project(&proj_id, vec![], None);
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/project-sign-in-methods/{proj_id}"),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    // Ensure server email is configured so /send-sso-sign-in-links accepts the request (#13904).
    app.store
        .set_server_email_config(Some(ou_auth::server_sending::ServerEmailConfig {
            email_server_type: Some("Custom SMTP".to_string()),
            smtp_host: Some("smtp.example.com".to_string()),
            smtp_port: Some(587),
            smtp_from_email: Some("noreply@example.com".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..Default::default()
        }));
    let (st, _, _) = app
        .post_json(
            "/api/identity/send-sso-sign-in-links",
            json!({"email":"invited@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    app.store
        .seed_reseller("res-1", "partner", "ResellerPass1!");
    let (st, _, res_auth) = app
        .post_json(
            "/api/identity/reseller/auth/res-1",
            json!({"username":"partner","password":"ResellerPass1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(res_auth["access"].is_string());

    let (st, headers, cert_bytes) = app
        .get_req("/api/identity/saml-signing-certificate", &[])
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8(cert_bytes)?.contains("BEGIN CERTIFICATE"));
    // A browser saves it as a file that says what it is.
    let saved_as = headers.get(header::CONTENT_DISPOSITION);
    let saved_as = saved_as.and_then(|value| value.to_str().ok());
    let file = "attachment; filename=\"oneuptime-saml-signing.crt\"";
    assert_eq!(saved_as, Some(file));

    Ok(())
}

// ============================================================================
// E2E Test 2: WebAuthn, Security Keys, Discoverable Passkeys & Mobile PKCE
// ============================================================================

async fn e2e_webauthn_security_keys_passkeys_and_mobile_passkey_pkce(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = TestApp::new(false)?;
    let origin = "https://oneuptime.example.com";

    // Create user & sign in
    let (st, su_hdrs, su) = app
        .post_json(
            "/api/identity/signup",
            json!({"email":"pk@example.com","password":passphrase("Violet"),"name":"PK User"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    // Node signs a new account in by its cookies alone.
    let user_id = su["_id"].as_str().ok_or("uid")?.to_string();
    let jwt = set_cookie(&su_hdrs, "user-token")?;
    let sess_id = session_of(&jwt)?;
    let auth = format!("Bearer {jwt}");

    // /api/user-webauthn/generate-registration-options requires reauthentication (400 + refusalCode)
    let (st, _, reauth_body) = app
        .post_json(
            "/api/user-webauthn/generate-registration-options",
            json!({"isPasskey": true}),
            &[("authorization", &auth)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(reauth_body["refusalCode"], "reauthentication_required");
    assert_eq!(reauth_body["reauthenticationPurpose"], "OwnSignIn");

    app.state
        .challenges
        .set(
            &ou_auth::reauthentication::reauthentication_confirmed_key(&sess_id),
            json!({ "userId": user_id, "confirmedAt": Utc::now().timestamp_millis() }).to_string(),
            std::time::Duration::from_secs(600),
        )
        .await?;

    // Register a real ES256 discoverable passkey via /api/user-webauthn/*
    let (st, _, reg_opts) = app
        .post_json(
            "/api/user-webauthn/generate-registration-options",
            json!({"isPasskey": true}),
            &[("authorization", &auth)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let reg_chal = reg_opts["challenge"].as_str().ok_or("reg_chal")?;

    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)
        .map_err(|_| "ecdsa gen")?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|_| "ecdsa kp")?;
    let cose = encode_es256_cose_key(kp.public_key().as_ref());
    let cred_raw = b"passkey-cred-01";
    let cred_b64 = URL_SAFE_NO_PAD.encode(cred_raw);

    let reg_cd = serde_json::to_vec(&json!({
        "type": "webauthn.create",
        "challenge": reg_chal,
        "origin": origin,
    }))?;
    let reg_ad = build_webauthn_auth_data(
        "oneuptime.example.com",
        0x01 | 0x04 | 0x40,
        1,
        Some((cred_raw, &cose)),
    );

    let (st, _, ver_reg) = app
        .post_json(
            "/api/user-webauthn/verify-registration",
            json!({
                "name": "iPhone Passkey",
                "credential": browser_registration(cred_raw, &reg_cd, &reg_ad, &["internal"]),
            }),
            &[("authorization", &auth)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ver_reg["backupCodes"].as_array().map(Vec::len), Some(10));
    // Whoever registered the first key can sign in with those codes: the account's owner is told.
    app.settled().await?;
    let told = app.mailer.sent_security();
    let told = told.last().ok_or("nobody was told of the codes")?;
    let made = AccountSecurityEvent::BackupCodesCreated { count: 10 };
    assert_eq!((told.to.as_str(), &told.event), ("pk@example.com", &made));
    // A key asks for nothing until the account turns two-factor sign-in on.
    let (st, _, refused) = app
        .post_json(
            "/api/identity/security-key-sign-in-options",
            json!({"email":"pk@example.com","password":passphrase("Violet")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let not_enabled = "Two factor authentication is not enabled for this account.";
    assert_eq!(refused, json!({ "message": not_enabled }));
    let mut account = app
        .store
        .find_user_by_email("pk@example.com")
        .await?
        .ok_or("pk user")?;
    account.enable_two_factor_auth = true;
    app.store.upsert_user(account).await?;

    // Security key sign-in options + verify-webauthn-auth (2FA with UV=0 allowed!)
    let (st, _, sk_opts) = app
        .post_json(
            "/api/identity/security-key-sign-in-options",
            json!({"email":"pk@example.com","password":passphrase("Violet")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let sk_chal = sk_opts["options"]["challenge"].as_str().ok_or("sk chal")?;
    let sk_cd =
        serde_json::to_vec(&json!({"type":"webauthn.get","challenge":sk_chal,"origin":origin}))?;
    let sk_ad = build_webauthn_auth_data("oneuptime.example.com", 0x01, 2, None);
    let mut sk_msg = sk_ad.clone();
    sk_msg.extend_from_slice(&Sha256::digest(&sk_cd));
    let sk_sig = kp.sign(&rng, &sk_msg).map_err(|_| "sign")?;
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-webauthn-auth",
            json!({
                "email":"pk@example.com",
                "password":passphrase("Violet"),
                "credential": browser_assertion(&cred_b64, &sk_cd, &sk_ad, sk_sig.as_ref(), None),
            }),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // Mobile Passkey PKCE login flow: /passkey-login-options -> /passkey-login -> /mobile-passkey-exchange
    let verifier = "p".repeat(64);
    let pkce_challenge = sha256_b64url(&verifier);
    let pkce_state = "s".repeat(48);

    // Wrong Origin rejected!
    let (st, _, _) = app
        .post_json(
            "/api/identity/passkey-login-options",
            json!({}),
            &[("origin", "https://evil.example.com")],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    let (st, pk_hdrs, pk_opts) = app
        .post_json(
            "/api/identity/passkey-login-options",
            json!({
                "mobileAuth": {
                    "codeChallenge": pkce_challenge,
                    "codeChallengeMethod": "S256",
                    "state": pkce_state,
                }
            }),
            &[("origin", origin)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let pk_cookie = cookie_header_from_set_cookies(&pk_hdrs);
    assert!(pk_cookie.contains("oneuptime-passkey-login="));
    let pk_chal = pk_opts["options"]["challenge"].as_str().ok_or("pk chal")?;

    let pk_cd =
        serde_json::to_vec(&json!({"type":"webauthn.get","challenge":pk_chal,"origin":origin}))?;
    let pk_ad = build_webauthn_auth_data("oneuptime.example.com", 0x01 | 0x04, 3, None);
    let mut pk_msg = pk_ad.clone();
    pk_msg.extend_from_slice(&Sha256::digest(&pk_cd));
    let pk_sig = kp.sign(&rng, &pk_msg).map_err(|_| "sign")?;

    let (st, _, pk_login_resp) = app
        .post_json(
            "/api/identity/passkey-login",
            json!({
                "credential": browser_assertion(
                    &cred_b64,
                    &pk_cd,
                    &pk_ad,
                    pk_sig.as_ref(),
                    Some(user_id.as_bytes()),
                ),
            }),
            &[("origin", origin), ("cookie", &pk_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let callback = pk_login_resp["mobileAuth"]["callbackUrl"]
        .as_str()
        .ok_or("callback")?;
    let mobile_code = url::Url::parse(callback)?
        .query_pairs()
        .find(|(name, _)| name == "code")
        .map(|(_, value)| value.into_owned())
        .ok_or("mobile code")?;

    let (st, exch_hdrs, exch) = app
        .post_json(
            "/api/identity/mobile-passkey-exchange",
            json!({"code": mobile_code, "codeVerifier": verifier, "state": pkce_state}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    // Node's account answer, the app's tokens in `_miscData`; no cookies.
    assert_eq!(exch["_id"], user_id);
    assert!(exch["_miscData"]["accessToken"].is_string(), "{exch}");
    assert!(exch.get("enableTwoFactorAuth").is_none(), "{exch}");
    assert!(exch_hdrs.get(header::SET_COOKIE).is_none());

    // The account has a passkey: no other is set up while signing in.
    let (st, _, refused) = app
        .post_json(
            "/api/identity/security-key-enrolment-options",
            json!({"email":"pk@example.com","password":passphrase("Violet"),"mobileHandOff": true}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let set_up = "Two factor authentication is already set up for this account.";
    assert_eq!(refused, json!({ "message": set_up }));

    // One that must have a second step and has none sets its first up, from
    // the phone: /security-key-enrolment-options (mobile hand-off), then
    // /mobile-passkey-enrolment-options, then /verify-security-key-enrolment.
    let mut required = app
        .store
        .find_user_by_email("pk@example.com")
        .await?
        .ok_or("pk user")?;
    required.id = Uuid::new_v4().to_string();
    required.email = "new-phone@example.com".to_string();
    required.enable_two_factor_auth = true;
    app.store.upsert_user(required).await?;
    let (st, _, enrol_opts) = app
        .post_json(
            "/api/identity/security-key-enrolment-options",
            json!({"email":"new-phone@example.com","password":passphrase("Violet"),"mobileHandOff": true}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let hand_off_id = enrol_opts["handOffId"].as_str().ok_or("handOffId")?;
    let (st, _, m_opts) = app
        .post_json(
            "/api/identity/mobile-passkey-enrolment-options",
            json!({"handOffId": hand_off_id}),
            &[("origin", origin)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let m_chal = m_opts["options"]["challenge"].as_str().ok_or("m chal")?;
    let cred2 = b"passkey-cred-02";
    let reg2_cd =
        serde_json::to_vec(&json!({"type":"webauthn.create","challenge":m_chal,"origin":origin}))?;
    let reg2_ad = build_webauthn_auth_data(
        "oneuptime.example.com",
        0x01 | 0x04 | 0x40,
        1,
        Some((cred2, &cose)),
    );
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-security-key-enrolment",
            json!({
                "email":"new-phone@example.com",
                "password":passphrase("Violet"),
                "credential": browser_registration(cred2, &reg2_cd, &reg2_ad, &["hybrid"]),
            }),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    Ok(())
}

// ============================================================================
// E2E Test 3: All 5 SAML Scopes + SLO + Hosted Confirmation + Mobile SSO PKCE
// ============================================================================

async fn e2e_all_five_saml_scopes_slo_and_mobile_sso_exchange(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = TestApp::new(false)?;
    let idp_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
    let idp_cert = build_self_signed_rsa_x509_pem(&idp_kp, "idp.example.com")?;

    let proj_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    app.store
        .seed_project(&proj_id, vec![team_id.clone()], Some(10));

    let proj_sso_id = Uuid::new_v4().to_string();
    let global_sso_id = Uuid::new_v4().to_string();
    let sp_id = Uuid::new_v4().to_string();
    let sp_sso_id = Uuid::new_v4().to_string();
    let dash_id = Uuid::new_v4().to_string();
    let dash_sso_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let form_sso_id = Uuid::new_v4().to_string();

    app.store.seed_saml_provider(SamlProviderConfig {
        id: proj_sso_id.clone(),
        owner_id: Some(proj_id.clone()),
        name: "Okta Project".to_string(),
        description: "Project SAML".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: Some("https://idp.example.com/slo".to_string()),
        sign_out_of_identity_provider: true,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![team_id.clone()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    app.store.seed_saml_provider(SamlProviderConfig {
        id: global_sso_id.clone(),
        owner_id: None,
        name: "Global Okta".to_string(),
        description: "Global SAML".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: Some("https://idp.example.com/slo".to_string()),
        sign_out_of_identity_provider: true,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![GlobalSsoAttachment {
            project_id: proj_id.clone(),
            is_enabled: true,
            valid_team_ids: vec![team_id.clone()],
        }],
    });
    for (kind, res_id, sso_id, pub_url) in [
        (
            PrivateResourceKind::StatusPage,
            &sp_id,
            &sp_sso_id,
            "https://status.example.com",
        ),
        (
            PrivateResourceKind::Dashboard,
            &dash_id,
            &dash_sso_id,
            "https://dash.example.com",
        ),
        (
            PrivateResourceKind::Form,
            &form_id,
            &form_sso_id,
            "https://form.example.com",
        ),
    ] {
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: res_id.clone(),
            project_id: res_id.clone(),
            require_sign_in: true,
            allow_password_sign_in: true,
            public_url: pub_url.to_string(),
            name: "Private Page".to_string(),
            allow_magic_link_sign_in: true,
        });
        app.store.seed_saml_provider(SamlProviderConfig {
            id: sso_id.clone(),
            owner_id: Some(res_id.clone()),
            name: "Private SAML".to_string(),
            description: "Private".to_string(),
            is_enabled: true,
            sign_on_url: "https://idp.example.com/sso".to_string(),
            sign_out_url: None,
            sign_out_of_identity_provider: false,
            issuer_url: "https://idp.example.com".to_string(),
            public_certificate_pem: idp_cert.clone(),
            signature_method: None,
            digest_method: None,
            default_team_ids: vec![],
            disable_sign_up_with_sso: false,
            global_attachments: vec![],
        });
    }

    // 1. Project SAML SP-initiated + ACS POST + Entra objectId binding + Project SLO POST
    let (st, _, _) = app
        .get_req(&format!("/api/identity/sso/{proj_id}/{proj_sso_id}"), &[])
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    let sp_proj = SamlServiceProvider::for_project_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &proj_id,
        &proj_sso_id,
    );
    let proj_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_proj,
        "samluser@example.com",
        Some("11111111-2222-4333-8444-555555555555"),
    )?;
    let (st, hdrs, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_id}/{proj_sso_id}"),
            &[("SAMLResponse", &STANDARD.encode(&proj_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    assert!(cookie_header_from_set_cookies(&hdrs).contains(&format!("sso-{proj_id}=")));

    // Replay of exact same assertion MUST fail with 400!
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_id}/{proj_sso_id}"),
            &[("SAMLResponse", &STANDARD.encode(&proj_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Different Entra objectId for same email renders HTML refusal page (#14488 #6)!
    let mismatch_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_proj,
        "samluser@example.com",
        Some("99999999-2222-4333-8444-555555555555"),
    )?;
    let (st, hdrs, body) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_id}/{proj_sso_id}"),
            &[("SAMLResponse", &STANDARD.encode(&mismatch_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(hdrs
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.contains("text/html")));
    assert!(String::from_utf8_lossy(&body).contains("This account is linked to someone else."));

    // Project SLO POST (signed IdP LogoutRequest)
    let slo_url = sp_proj.single_logout_url.as_deref().ok_or("slo")?;
    let lo_base = format!(
        r#"<samlp:LogoutRequest xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_slo_1" Version="2.0" IssueInstant="{}" Destination="{slo_url}"><saml:Issuer>https://idp.example.com</saml:Issuer><saml:NameID>samluser@example.com</saml:NameID></samlp:LogoutRequest>"#,
        Utc::now().to_rfc3339()
    );
    let lo_sig = build_enveloped_rsa_sha256_signature_xml(&lo_base, "_slo_1", &idp_kp, None)?;
    let lo_signed = lo_base.replace("</saml:Issuer>", &format!("</saml:Issuer>{lo_sig}"));
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/idp-logout/{proj_id}/{proj_sso_id}"),
            &[("SAMLRequest", &STANDARD.encode(lo_signed.as_bytes()))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    // 2. Global SAML with Mobile PKCE hand-off -> /mobile-sso-exchange!
    let verifier = "m".repeat(64);
    let challenge = sha256_b64url(&verifier);
    let state_param = "t".repeat(48);
    let (st, start_hdrs, _) = app
        .get_req(
            &format!(
                "/api/identity/global-sso/{global_sso_id}?mobile=true&codeChallenge={challenge}&codeChallengeMethod=S256&state={state_param}"
            ),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let intent_cookie = cookie_header_from_set_cookies(&start_hdrs);
    let loc = start_hdrs
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or("loc")?;
    let relay_state = Url::parse(loc)?
        .query_pairs()
        .find(|(k, _)| k == "RelayState")
        .map(|(_, v)| v.into_owned())
        .ok_or("RelayState")?;

    let sp_global = SamlServiceProvider::for_global_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &global_sso_id,
    );
    let global_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_global,
        "globalmobile@example.com",
        None,
    )?;
    let (st, acs_hdrs, _) = app
        .post_form(
            &format!("/api/identity/global-idp-login/{global_sso_id}"),
            &[
                ("SAMLResponse", &STANDARD.encode(&global_xml)),
                ("RelayState", &relay_state),
            ],
            &[("cookie", &intent_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let deep_link = acs_hdrs
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or("deep link")?;
    assert!(deep_link.starts_with("oneuptime://sso-callback?code="));
    let mobile_code = Url::parse(deep_link)?
        .query_pairs()
        .find(|(k, _)| k == "code")
        .map(|(_, v)| v.into_owned())
        .ok_or("code")?;

    let (st, _, exch) = app
        .post_json(
            "/api/identity/mobile-sso-exchange",
            json!({"code": mobile_code, "codeVerifier": verifier, "state": state_param}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(exch["email"], "globalmobile@example.com");
    assert!(exch["globalSsoToken"].is_string());

    // Global SAML SP login & Global SLO GET (unsigned Entra-style LogoutResponse matching own request ID!)
    let (st, _, _) = app
        .get_req(&format!("/api/identity/global-sso/{global_sso_id}"), &[])
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    let own_req_id = ou_auth::saml::SamlSingleLogout::create_request_id(
        "GlobalSSO",
        &global_sso_id,
        &app.sp_saml_key,
        Utc::now(),
    );
    let g_slo_url = sp_global.single_logout_url.as_deref().ok_or("g slo")?;
    let g_lo_resp_xml = format!(
        r#"<samlp:LogoutResponse xmlns:samlp="{SAML_PROTOCOL_NS}" xmlns:saml="{SAML2_ASSERTION_NS}" ID="_glr1" Version="2.0" IssueInstant="{}" Destination="{g_slo_url}" InResponseTo="{own_req_id}"><saml:Issuer>https://idp.example.com</saml:Issuer><samlp:Status><samlp:StatusCode Value="{SAML_STATUS_SUCCESS}"/></samlp:Status></samlp:LogoutResponse>"#,
        Utc::now().to_rfc3339()
    );
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/global-idp-logout/{global_sso_id}"),
            &[("SAMLResponse", &STANDARD.encode(g_lo_resp_xml.as_bytes()))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    // 3. StatusPage, Dashboard & Form SAML start -> ACS -> exchange-login-code
    for (start_uri, acs_uri, exch_uri, sp_cfg, email) in [
        (
            format!("/api/identity/status-page-sso/{sp_id}/{sp_sso_id}"),
            format!("/api/identity/status-page-idp-login/{sp_id}/{sp_sso_id}"),
            format!("/status-page/exchange-login-code/{sp_id}"),
            SamlServiceProvider::for_status_page_sso(
                HttpProtocol::Https,
                "oneuptime.example.com",
                &sp_id,
                &sp_sso_id,
            ),
            "sp-reader@example.com",
        ),
        (
            format!("/api/identity/dashboard-sso/{dash_id}/{dash_sso_id}"),
            format!("/api/identity/dashboard-idp-login/{dash_id}/{dash_sso_id}"),
            format!("/api/dashboard/private-user/exchange-login-code/{dash_id}"),
            SamlServiceProvider::for_dashboard_sso(
                HttpProtocol::Https,
                "oneuptime.example.com",
                &dash_id,
                &dash_sso_id,
            ),
            "dash-reader@example.com",
        ),
        (
            format!("/api/identity/form-sso/{form_id}/{form_sso_id}"),
            format!("/api/identity/form-idp-login/{form_id}/{form_sso_id}"),
            format!("/api/form/private-user/exchange-login-code/{form_id}"),
            SamlServiceProvider::for_form_sso(
                HttpProtocol::Https,
                "oneuptime.example.com",
                &form_id,
                &form_sso_id,
            ),
            "form-reader@example.com",
        ),
    ] {
        let (st, _, _) = app.get_req(&start_uri, &[]).await?;
        assert_eq!(st, StatusCode::FOUND);
        let xml = sign_saml_assertion_xml(
            &idp_kp,
            &idp_cert,
            "https://idp.example.com",
            &sp_cfg,
            email,
            None,
        )?;
        let (st, hdrs, _) = app
            .post_form(&acs_uri, &[("SAMLResponse", &STANDARD.encode(&xml))], &[])
            .await?;
        assert_eq!(st, StatusCode::FOUND);
        let loc = hdrs
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?;
        let code = Url::parse(loc)?
            .query_pairs()
            .find(|(k, _)| k == "loginCode")
            .map(|(_, v)| v.into_owned())
            .ok_or("loginCode")?;
        let (st, _, exch_body) = app
            .post_json(&exch_uri, json!({"loginCode": code}), &[])
            .await?;
        assert_eq!(st, StatusCode::OK);
        // A status page answers its private user; a dashboard or a form
        // the address alone.
        let answered = exch_body["email"]
            .as_str()
            .or_else(|| exch_body["email"]["value"].as_str());
        assert_eq!(answered, Some(email), "{exch_body}");
    }

    // Signing out of a session the project's SAML provider gave sends the browser on to the
    // provider's Sign Out URL with a signed LogoutRequest, as the provider asks (Node's
    // `IdentityProviderSignOut.getSignOutUrl`); a password session has nowhere to go.
    let again_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_proj,
        "samluser@example.com",
        Some("11111111-2222-4333-8444-555555555555"),
    )?;
    let (st, signed_in, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_id}/{proj_sso_id}"),
            &[("SAMLResponse", &STANDARD.encode(&again_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let cookies = cookie_header_from_set_cookies(&signed_in);
    let (st, _, answer) = app
        .post_json("/api/identity/logout", json!({}), &[("cookie", &cookies)])
        .await?;
    assert_eq!(st, StatusCode::OK);
    let url = answer["identityProviderSignOutUrl"]
        .as_str()
        .ok_or("no identityProviderSignOutUrl")?;
    let url = Url::parse(url)?;
    assert_eq!(url.host_str(), Some("idp.example.com"));
    assert_eq!(url.path(), "/slo");
    let params: Vec<String> = url.query_pairs().map(|(k, _)| k.into_owned()).collect();
    for name in ["SAMLRequest", "SigAlg", "Signature"] {
        assert!(params.iter().any(|p| p == name), "{name}: {url}");
    }

    // 4. Hosted Project SSO Confirmation GET & POST flow
    let hosted = TestApp::new(true)?;
    hosted
        .store
        .seed_project(&proj_id, vec![team_id.clone()], None);
    hosted.store.seed_saml_provider(SamlProviderConfig {
        id: proj_sso_id.clone(),
        owner_id: Some(proj_id.clone()),
        name: "Hosted Okta".to_string(),
        description: "".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![team_id.clone()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let hosted_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_proj,
        "hostednew@example.com",
        None,
    )?;
    let (st, _, bytes) = hosted
        .post_form(
            &format!("/api/identity/idp-login/{proj_id}/{proj_sso_id}"),
            &[("SAMLResponse", &STANDARD.encode(&hosted_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let check_email_html = String::from_utf8(bytes)?;
    assert!(check_email_html.contains("Check your email."));
    // The link goes to the mailbox; the test reads it where the owner would.
    let mailed = hosted.state.after_answer.wait();
    tokio::time::timeout(std::time::Duration::from_secs(30), mailed).await?;
    let link = hosted
        .mailer
        .sent_extended()
        .into_iter()
        .find(|mail| mail.to == "hostednew@example.com")
        .and_then(|mail| mail.link)
        .ok_or("confirmation link")?;
    let link = Url::parse(&link)?;
    let account = link
        .query_pairs()
        .find(|(k, _)| k == "account")
        .map(|(_, v)| v.into_owned())
        .ok_or("account")?;

    let conf_uri = format!("/api/identity/sso-sign-in-confirmation/saml/{proj_id}/{proj_sso_id}");
    let (st, _, _) = hosted
        .get_req(&format!("{conf_uri}?account={account}"), &[])
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, post_conf) = hosted
        .post_for_page(&conf_uri, json!({ "account": account }))
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(post_conf.contains("\"sso-confirmation-title\">Single sign-on confirmed.</h2>"));

    Ok(())
}

// ============================================================================
// E2E Test 4: All 5 OIDC Scopes + Google/Microsoft Sign-In + Private User Auth
// ============================================================================

async fn e2e_all_five_oidc_scopes_google_microsoft_and_private_user_auth(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = TestApp::new(false)?;
    let rng = SystemRandom::new();
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).map_err(|_| "ec")?;
    let oidc_kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())
        .map_err(|_| "kp")?;
    let jwks_bytes = serde_json::to_vec(&es256_jwks(&oidc_kp, "k1"))?;

    let disc_url = "https://oidc.example.com/.well-known/openid-configuration";
    app.fetcher.set(
        disc_url,
        200,
        serde_json::to_vec(&OidcDiscoveryDocument {
            issuer: "https://oidc.example.com".to_string(),
            authorization_endpoint: "https://oidc.example.com/authorize".to_string(),
            token_endpoint: "https://oidc.example.com/token".to_string(),
            jwks_uri: "https://oidc.example.com/jwks".to_string(),
            userinfo_endpoint: None,
            id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
            token_endpoint_auth_methods_supported: None,
            end_session_endpoint: None,
            authorization_response_iss_parameter_supported: None,
        })?,
    );
    app.fetcher
        .set("https://oidc.example.com/jwks", 200, jwks_bytes.clone());
    let social_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
    let social_jwks = serde_json::to_vec(&rs256_jwks(&social_kp, "rk1"))?;
    app.fetcher.set(
        "https://www.googleapis.com/oauth2/v3/certs",
        200,
        social_jwks.clone(),
    );
    app.fetcher.set(
        "https://login.microsoftonline.com/common/discovery/v2.0/keys",
        200,
        social_jwks,
    );

    let proj_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    app.store
        .seed_project(&proj_id, vec![team_id.clone()], None);

    let proj_oidc_id = Uuid::new_v4().to_string();
    let glob_oidc_id = Uuid::new_v4().to_string();
    let sp_id = Uuid::new_v4().to_string();
    let sp_oidc_id = Uuid::new_v4().to_string();
    let dash_id = Uuid::new_v4().to_string();
    let dash_oidc_id = Uuid::new_v4().to_string();
    let form_id = Uuid::new_v4().to_string();
    let form_oidc_id = Uuid::new_v4().to_string();

    // The pages first: a page's provider is kept for a page that is there.
    for (kind, res_id, url) in [
        (
            PrivateResourceKind::StatusPage,
            &sp_id,
            "https://sp.example.com",
        ),
        (
            PrivateResourceKind::Dashboard,
            &dash_id,
            "https://dash.example.com",
        ),
        (
            PrivateResourceKind::Form,
            &form_id,
            "https://form.example.com",
        ),
    ] {
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: res_id.clone(),
            project_id: res_id.clone(),
            require_sign_in: true,
            allow_password_sign_in: true,
            public_url: url.to_string(),
            name: "Private Page".to_string(),
            allow_magic_link_sign_in: true,
        });
    }

    for (id, owner, default_teams, atts) in [
        (
            proj_oidc_id.clone(),
            Some(proj_id.clone()),
            vec![team_id.clone()],
            vec![],
        ),
        (
            glob_oidc_id.clone(),
            None,
            vec![],
            vec![GlobalSsoAttachment {
                project_id: proj_id.clone(),
                is_enabled: true,
                valid_team_ids: vec![team_id.clone()],
            }],
        ),
        (sp_oidc_id.clone(), Some(sp_id.clone()), vec![], vec![]),
        (dash_oidc_id.clone(), Some(dash_id.clone()), vec![], vec![]),
        (form_oidc_id.clone(), Some(form_id.clone()), vec![], vec![]),
    ] {
        app.store.seed_oidc_provider(OidcProviderConfig {
            id,
            owner_id: owner,
            name: "Test OIDC".to_string(),
            description: "OIDC".to_string(),
            is_enabled: true,
            discovery_url: disc_url.to_string(),
            issuer_url: "https://oidc.example.com".to_string(),
            // As Node keeps a provider: its endpoints are discovered.
            authorization_endpoint: String::new(),
            client_id: "oidc-cid".to_string(),
            client_secret: "oidc-sec".to_string(),
            scopes: "openid email profile".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: default_teams,
            disable_sign_up_with_sso: false,
            global_attachments: atts,
            sign_out_of_identity_provider: false,
        });
    }

    // Exercise all 5 OIDC scopes end-to-end!
    let now_ts = Utc::now().timestamp();
    let scopes = [
        (
            format!("/api/identity/oidc/{proj_id}/{proj_oidc_id}"),
            format!("/api/identity/oidc-callback/{proj_id}/{proj_oidc_id}"),
            "proj-oidc@example.com",
        ),
        (
            format!("/api/identity/global-oidc/{glob_oidc_id}"),
            format!("/api/identity/global-oidc-callback/{glob_oidc_id}"),
            "glob-oidc@example.com",
        ),
        (
            format!("/api/identity/status-page-oidc/{sp_id}/{sp_oidc_id}"),
            format!("/api/identity/status-page-oidc-callback/{sp_id}/{sp_oidc_id}"),
            "sp-oidc@example.com",
        ),
        (
            format!("/api/identity/dashboard-oidc/{dash_id}/{dash_oidc_id}"),
            format!("/api/identity/dashboard-oidc-callback/{dash_id}/{dash_oidc_id}"),
            "dash-oidc@example.com",
        ),
        (
            format!("/api/identity/form-oidc/{form_id}/{form_oidc_id}"),
            format!("/api/identity/form-oidc-callback/{form_id}/{form_oidc_id}"),
            "form-oidc@example.com",
        ),
    ];

    for (start_uri, cb_uri, email) in scopes {
        let (st, hdrs, _) = app.get_req(&start_uri, &[]).await?;
        assert_eq!(st, StatusCode::FOUND);
        let state_cookie = cookie_header_from_set_cookies(&hdrs);
        let loc = hdrs
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?;
        let parsed = Url::parse(loc)?;
        assert!(
            loc.starts_with("https://oidc.example.com/authorize?"),
            "{loc}"
        );
        let st_param = parsed
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .ok_or("state")?;
        let nonce_param = parsed
            .query_pairs()
            .find(|(k, _)| k == "nonce")
            .map(|(_, v)| v.into_owned())
            .ok_or("nonce")?;

        let id_tok = sign_es256_id_token(
            &oidc_kp,
            "k1",
            &json!({
                "iss": "https://oidc.example.com",
                "aud": "oidc-cid",
                "nonce": nonce_param,
                "sub": format!("sub-{email}"),
                "email": email,
                "email_verified": true,
                "name": "OIDC User",
                "exp": now_ts + 300,
            }),
        )?;
        app.fetcher.set(
            "https://oidc.example.com/token",
            200,
            serde_json::to_vec(&json!({"id_token": id_tok, "access_token": "at"}))?,
        );

        let (st, _, _) = app
            .get_req(
                &format!("{cb_uri}?code=code-1&state={st_param}"),
                &[("cookie", &state_cookie)],
            )
            .await?;
        assert_eq!(st, StatusCode::FOUND);
    }

    // Verify OidcEmailVerificationGate refuses unverified email on Project OIDC!
    let (st, hdrs, _) = app
        .get_req(&format!("/api/identity/oidc/{proj_id}/{proj_oidc_id}"), &[])
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let sc = cookie_header_from_set_cookies(&hdrs);
    let parsed = Url::parse(
        hdrs.get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?,
    )?;
    let st_p = parsed
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("state")?;
    let nonce_p = parsed
        .query_pairs()
        .find(|(k, _)| k == "nonce")
        .map(|(_, v)| v.into_owned())
        .ok_or("nonce")?;
    let unverified_tok = sign_es256_id_token(
        &oidc_kp,
        "k1",
        &json!({
            "iss": "https://oidc.example.com",
            "aud": "oidc-cid",
            "nonce": nonce_p,
            "sub": "sub-unv",
            "email": "unv@example.com",
            "email_verified": false,
            "exp": now_ts + 300,
        }),
    )?;
    app.fetcher.set(
        "https://oidc.example.com/token",
        200,
        serde_json::to_vec(&json!({"id_token": unverified_tok}))?,
    );
    let (st, _, body) = app
        .get_req(
            &format!("/api/identity/oidc-callback/{proj_id}/{proj_oidc_id}?code=c1&state={st_p}"),
            &[("cookie", &sc)],
        )
        .await?;
    // Node renders the page that says why (OidcEmailVerificationGate).
    assert_eq!(st, StatusCode::OK);
    let page = String::from_utf8_lossy(&body);
    assert!(page.contains("Your identity provider did not confirm your email address."));

    // Google Sign-In & Microsoft Sign-In end-to-end
    for (sign_in_uri, cb_uri, tok_url, claims_fn) in [
        (
            "/api/identity/google/sign-in",
            "/api/identity/google/callback",
            "https://oauth2.googleapis.com/token",
            Box::new(move |nonce: String| {
                json!({
                    "iss": "https://accounts.google.com",
                    "aud": "google-cid",
                    "nonce": nonce,
                    "sub": "g-sub-1",
                    "email": "guser@gmail.com",
                    "email_verified": true,
                    "name": "Google User",
                    "exp": now_ts + 300,
                })
            }) as Box<dyn Fn(String) -> Value>,
        ),
        (
            "/api/identity/microsoft/sign-in",
            "/api/identity/microsoft/callback",
            "https://login.microsoftonline.com/common/oauth2/v2.0/token",
            Box::new(move |nonce: String| {
                json!({
                    "tid": MICROSOFT_CONSUMER_TENANT_ID,
                    "iss": format!("https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"),
                    "aud": "ms-cid",
                    "nonce": nonce,
                    "oid": "ms-oid-1",
                    "email": "msuser@outlook.com",
                    "name": "MS User",
                    "exp": now_ts + 300,
                })
            }) as Box<dyn Fn(String) -> Value>,
        ),
    ] {
        let (st, hdrs, _) = app.get_req(sign_in_uri, &[]).await?;
        assert_eq!(st, StatusCode::FOUND);
        let sc = cookie_header_from_set_cookies(&hdrs);
        let parsed = Url::parse(
            hdrs.get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("loc")?,
        )?;
        let st_p = parsed
            .query_pairs()
            .find(|(k, _)| k == "state")
            .map(|(_, v)| v.into_owned())
            .ok_or("state")?;
        let nonce_p = parsed
            .query_pairs()
            .find(|(k, _)| k == "nonce")
            .map(|(_, v)| v.into_owned())
            .ok_or("nonce")?;
        let tok = sign_rs256_id_token(&social_kp, "rk1", &claims_fn(nonce_p))?;
        app.fetcher
            .set(tok_url, 200, serde_json::to_vec(&json!({"id_token": tok}))?);
        let (st, cb_hdrs, _) = app
            .get_req(
                &format!("{cb_uri}?code=c1&state={st_p}"),
                &[("cookie", &sc)],
            )
            .await?;
        assert_eq!(st, StatusCode::FOUND);
        assert!(cookie_header_from_set_cookies(&cb_hdrs).contains("user-token="));
    }

    // StatusPage, Dashboard & Form private user password auth, refresh, logout, forgot/reset, magic link, sign-in-methods
    let salt = PasswordHash::generate_salt();
    let pw_hash = PasswordHash::hash("PrivatePass1!", &salt, &app.secret)?;
    for (kind, res_id, email) in [
        (
            PrivateResourceKind::StatusPage,
            &sp_id,
            "priv-sp@example.com",
        ),
        (
            PrivateResourceKind::Dashboard,
            &dash_id,
            "priv-dash@example.com",
        ),
        (PrivateResourceKind::Form, &form_id, "priv-form@example.com"),
    ] {
        app.store
            .upsert_private_user(PrivateUserRecord {
                id: Uuid::new_v4().to_string(),
                kind,
                resource_id: res_id.clone(),
                project_id: res_id.clone(),
                email: email.to_string(),
                password_hash: pw_hash.clone(),
                password_salt: Some(salt.clone()),
                reset_password_token: None,
                reset_password_expires_at: None,
                magic_link_token: None,
                magic_link_expires_at: None,
            })
            .await?;
    }

    // StatusPage private auth
    let (st, sp_hdrs, sp_login) = app
        .post_json(
            "/status-page/login",
            json!({"statusPageId": sp_id, "email": "priv-sp@example.com", "password": "PrivatePass1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(sp_login["_miscData"]["token"].is_string(), "{sp_login}");
    let sp_cookies = cookie_header_from_set_cookies(&sp_hdrs);
    let (st, _, sp_renewed) = app
        .post_json(
            &format!("/status-page/refresh-token/{sp_id}"),
            json!({}),
            &[("cookie", &sp_cookies)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(sp_renewed["_miscData"]["token"].is_string(), "{sp_renewed}");
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/logout/{sp_id}"),
            json!({}),
            &[("cookie", &sp_cookies)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    app.sends_email();
    let (st, _, sp_fp) = app
        .post_json(
            "/status-page/forgot-password",
            json!({"statusPageId": sp_id, "email": "priv-sp@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_fp, json!({}));
    let sp_reset_tok = emailed_private_reset_token(&app).await?;
    let (st, _, _) = app
        .post_json(
            "/status-page/reset-password",
            json!({"statusPageId": sp_id, "resetPasswordToken": sp_reset_tok, "password": "NewPrivatePassword2!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, sp_ml) = app
        .post_json(
            "/status-page/send-magic-link",
            json!({"statusPageId": sp_id, "email": "priv-sp@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(sp_ml, json!({}));
    let sp_ml_link = emailed_private_link(&app, "Sign in to ").await?;
    let sp_ml_tok = sp_ml_link.rsplit('/').next().unwrap_or_default();
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/login-with-magic-link/{sp_id}"),
            json!({"token": sp_ml_tok}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // Dashboard & Form private auth
    for (prefix, res_id, email, kind) in [
        (
            "/api/dashboard/private-user",
            &dash_id,
            "priv-dash@example.com",
            PrivateResourceKind::Dashboard,
        ),
        (
            "/api/form/private-user",
            &form_id,
            "priv-form@example.com",
            PrivateResourceKind::Form,
        ),
    ] {
        let (st, _, methods) = app
            .post_json(
                &format!("{prefix}/sign-in-methods/{res_id}"),
                json!({}),
                &[],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(methods["isPasswordSignInAllowed"], true);

        let (st, hdrs, login) = app
            .post_json(
                &format!("{prefix}/login/{res_id}"),
                json!({"email": email, "password": "PrivatePass1!"}),
                &[],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        let cookies = cookie_header_from_set_cookies(&hdrs);
        assert_eq!(login, json!({ "email": email }));
        let (st, _, renewed) = app
            .post_json(
                &format!("{prefix}/refresh-token/{res_id}"),
                json!({}),
                &[("cookie", &cookies)],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(renewed, json!({ "email": email }));
        let (st, _, _) = app
            .post_json(
                &format!("{prefix}/logout/{res_id}"),
                json!({}),
                &[("cookie", &cookies)],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _, fp) = app
            .post_json(
                &format!("{prefix}/forgot-password/{res_id}"),
                json!({"email": email}),
                &[],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(fp, json!({}));
        let reset_tok = emailed_private_reset_token(&app).await?;
        let kept = app.store.find_private_user_by_email(kind, res_id, email);
        let kept = kept.await?.and_then(|u| u.reset_password_token);
        assert!(kept.is_some_and(|kept| kept != reset_tok));
        let (st, _, _) = app
            .post_json(
                &format!("{prefix}/reset-password/{res_id}"),
                json!({"resetPasswordToken": reset_tok, "password": "NewPrivatePassword3!"}),
                &[],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
    }

    // Signing out of a session a project's OpenID Connect provider gave, while the provider asks
    // to sign people out of it too, sends the browser on to the provider's end_session_endpoint
    // with the sign-in's ID token, the client and the way back to OneUptime (Node's
    // `IdentityProviderSignOut.getOidcSignOutUrl`); what the session kept for it is forgotten
    // once the session has ended. A provider that does not ask for it keeps nothing, and its
    // sessions sign out of OneUptime alone.
    let out_discovery = "https://oidc-out.example.com/.well-known/openid-configuration";
    app.fetcher.set(
        out_discovery,
        200,
        serde_json::to_vec(&OidcDiscoveryDocument {
            issuer: "https://oidc-out.example.com".to_string(),
            authorization_endpoint: "https://oidc-out.example.com/authorize".to_string(),
            token_endpoint: "https://oidc-out.example.com/token".to_string(),
            jwks_uri: "https://oidc.example.com/jwks".to_string(),
            userinfo_endpoint: None,
            id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
            token_endpoint_auth_methods_supported: None,
            end_session_endpoint: Some("https://oidc-out.example.com/logout?tenant=t1".to_string()),
            authorization_response_iss_parameter_supported: None,
        })?,
    );
    let signs_out = Uuid::new_v4().to_string();
    let stays = Uuid::new_v4().to_string();
    for (id, sign_out_of_identity_provider) in [(&signs_out, true), (&stays, false)] {
        app.store.seed_oidc_provider(OidcProviderConfig {
            id: id.clone(),
            owner_id: Some(proj_id.clone()),
            name: "Signing-out OIDC".to_string(),
            description: String::new(),
            is_enabled: true,
            discovery_url: out_discovery.to_string(),
            issuer_url: "https://oidc-out.example.com".to_string(),
            authorization_endpoint: String::new(),
            client_id: "out-cid".to_string(),
            client_secret: "out-sec".to_string(),
            scopes: "openid email profile".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: vec![team_id.clone()],
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider,
            global_attachments: vec![],
        });
    }
    for (id, email, asks) in [
        (&signs_out, "oidc-out-1@example.com", true),
        (&stays, "oidc-out-2@example.com", false),
    ] {
        let (st, hdrs, _) = app
            .get_req(&format!("/api/identity/oidc/{proj_id}/{id}"), &[])
            .await?;
        assert_eq!(st, StatusCode::FOUND);
        let state_cookie = cookie_header_from_set_cookies(&hdrs);
        let loc = hdrs
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?;
        let loc = Url::parse(loc)?;
        let param = |name: &str| {
            loc.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
                .ok_or(format!("no {name}"))
        };
        let (state_param, nonce) = (param("state")?, param("nonce")?);
        let id_token = sign_es256_id_token(
            &oidc_kp,
            "k1",
            &json!({
                "iss": "https://oidc-out.example.com",
                "aud": "out-cid",
                "nonce": nonce,
                "sub": format!("sub-{email}"),
                "email": email,
                "email_verified": true,
                "exp": now_ts + 300,
            }),
        )?;
        app.fetcher.set(
            "https://oidc-out.example.com/token",
            200,
            serde_json::to_vec(&json!({"id_token": id_token, "access_token": "at"}))?,
        );
        let (st, signed_in, _) = app
            .get_req(
                &format!(
                    "/api/identity/oidc-callback/{proj_id}/{id}?code=code-2&state={state_param}"
                ),
                &[("cookie", &state_cookie)],
            )
            .await?;
        assert_eq!(st, StatusCode::FOUND);
        let session_id = session_of(&set_cookie(&signed_in, "user-token")?)?;
        let kept = app.store.find_session_by_id(&session_id).await?;
        let kept = kept.ok_or("no session")?.oidc_sign_in;
        let cookies = cookie_header_from_set_cookies(&signed_in);
        let (st, _, answer) = app
            .post_json("/api/identity/logout", json!({}), &[("cookie", &cookies)])
            .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(answer.get("loggedOut"), None, "{answer}");
        if asks {
            let kept = kept.ok_or("the sign-in kept nothing for its sign-out")?;
            assert_eq!(
                kept.end_session_endpoint,
                "https://oidc-out.example.com/logout?tenant=t1"
            );
            assert_eq!(kept.id_token, id_token);
            let url = answer["identityProviderSignOutUrl"]
                .as_str()
                .ok_or("no identityProviderSignOutUrl")?;
            let url = Url::parse(url)?;
            assert_eq!(url.host_str(), Some("oidc-out.example.com"));
            assert_eq!(url.path(), "/logout");
            let pairs: Vec<(String, String)> = url
                .query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect();
            let back = format!("{}/accounts", app.state.config.server_address());
            assert_eq!(
                pairs,
                vec![
                    ("tenant".to_string(), "t1".to_string()),
                    ("id_token_hint".to_string(), id_token.clone()),
                    ("client_id".to_string(), "out-cid".to_string()),
                    ("post_logout_redirect_uri".to_string(), back),
                ]
            );
        } else {
            assert_eq!(kept, None);
            assert_eq!(answer.get("identityProviderSignOutUrl"), None, "{answer}");
        }
        let ended = app.store.find_session_by_id(&session_id).await?;
        let ended = ended.ok_or("no session")?;
        assert!(ended.is_revoked);
        assert_eq!(ended.oidc_sign_in, None);
    }

    Ok(())
}

// ============================================================================
// E2E Test 5: Fail-Closed Security Guards, Edge Branches & Error Paths
// ============================================================================

async fn e2e_security_guards_fail_closed_and_error_branches(
) -> Result<(), Box<dyn std::error::Error>> {
    let app = TestApp::new(false)?;

    // 1. Create master admin + regular user + blocked user + legacy-hash user
    let (st, admin_hdrs, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"email":"master@example.com","password":"MasterPassword1!","name":"Master"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let admin_jwt = set_cookie(&admin_hdrs, "user-token")?;

    let (st, _, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"email":"regular@example.com","password":"RegularPassword1!","name":"Regular"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // Duplicate signup refused; the server no longer awaits its first account
    let (st, _, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"email":"regular@example.com","password":"RegularPassword1!","name":"Regular"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, awaiting) = app
        .post_json(
            "/api/identity/first-account",
            json!({"email":"x@example.com","password":"P1!","name":"X"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(awaiting, json!({ "isAwaitingFirstAccount": false }));

    // Legacy SHA-256 user upgrades transparently on login
    let legacy_salt = PasswordHash::generate_salt();
    let legacy_hash = PasswordHash::legacy_hash_v2("LegacyPass1!", &app.secret, &legacy_salt);
    app.store
        .upsert_user(ou_auth::router::UserRecord {
            id: Uuid::new_v4().to_string(),
            email: "legacy@example.com".to_string(),
            name: "Legacy".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: legacy_hash,
            password_salt: Some(legacy_salt),
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"legacy@example.com","password":"LegacyPass1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let upgraded = app
        .store
        .find_user_by_email("legacy@example.com")
        .await?
        .ok_or("upgraded")?;
    assert!(!PasswordHash::needs_upgrade(&upgraded.password_hash));

    // Config outage causes covered master admin login to FAIL CLOSED with 503!
    app.store.set_global_settings(GlobalAuthSettings {
        simulate_config_outage: true,
        ..Default::default()
    });
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"master@example.com","password":"MasterPassword1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // Server requires SSO + signup disabled: regular user refused, as signup is (400)
    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        disable_signup: true,
        ..Default::default()
    });
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"regular@example.com","password":"RegularPassword1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"email":"new@example.com","password":"NewPassword1!","name":"New"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    app.store.set_global_settings(GlobalAuthSettings::default());

    // Blocked user refused
    let mut reg_u = app
        .store
        .find_user_by_email("regular@example.com")
        .await?
        .ok_or("reg")?;
    reg_u.is_blocked = true;
    app.store.upsert_user(reg_u).await?;
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"regular@example.com","password":"RegularPassword1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Revoking invalid session ID returns 400; revoking unknown UUID session returns 404; logout works
    let auth_hdr = format!("Bearer {admin_jwt}");
    let (st, _, _) = app
        .post_json(
            "/api/identity/sessions/nonexistent/revoke",
            json!({}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/sessions/00000000-0000-4000-8000-000000000099/revoke",
            json!({}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = app
        .post_json(
            "/api/identity/logout",
            json!({}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // Reseller wrong credentials -> 400
    let (st, _, _) = app
        .post_json(
            "/api/identity/reseller/auth/unknown",
            json!({"username":"u","password":"p"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Project SAML refuses master admin on self-hosted (403) & NoTeams (400)
    let idp_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
    let idp_cert = build_self_signed_rsa_x509_pem(&idp_kp, "idp.example.com")?;
    let proj_full = Uuid::new_v4().to_string();
    let team_full = Uuid::new_v4().to_string();
    app.store
        .seed_project(&proj_full, vec![team_full.clone()], Some(1)); // 1 seat!
    let sso_full = Uuid::new_v4().to_string();
    app.store.seed_saml_provider(SamlProviderConfig {
        id: sso_full.clone(),
        owner_id: Some(proj_full.clone()),
        name: "Full SAML".to_string(),
        description: "".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp.example.com/sso".to_string(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.example.com".to_string(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![team_full.clone()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let sp_full = SamlServiceProvider::for_project_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &proj_full,
        &sso_full,
    );
    // Master admin MUST be blocked from project SAML with HTML refusal page (#14488 #6)!
    let admin_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_full,
        "master@example.com",
        None,
    )?;
    let (st, _, body) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_full}/{sso_full}"),
            &[("SAMLResponse", &STANDARD.encode(&admin_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(
        String::from_utf8_lossy(&body).contains("We could not sign you in with single sign-on.")
    );

    // Two newcomers join a project whose row has one seat: a server that bills nobody holds
    // nobody to a plan.
    let first_seat_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_full,
        "firstseat@example.com",
        None,
    )?;
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_full}/{sso_full}"),
            &[("SAMLResponse", &STANDARD.encode(&first_seat_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    let full_xml = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.example.com",
        &sp_full,
        "newseat@example.com",
        None,
    )?;
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_full}/{sso_full}"),
            &[("SAMLResponse", &STANDARD.encode(&full_xml))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    // Private resource negative branches: require_sign_in=false, allow_password_sign_in=false, wrong password
    let no_signin_id = Uuid::new_v4().to_string();
    let sso_only_id = Uuid::new_v4().to_string();
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: no_signin_id.clone(),
        project_id: no_signin_id.clone(),
        require_sign_in: false,
        allow_password_sign_in: true,
        public_url: "https://d.example.com".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::Dashboard,
        resource_id: sso_only_id.clone(),
        project_id: sso_only_id.clone(),
        require_sign_in: true,
        allow_password_sign_in: false,
        public_url: "https://d.example.com".to_string(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    let (st, _, _) = app
        .post_json(
            &format!("/api/dashboard/private-user/login/{no_signin_id}"),
            json!({"email":"a@b.com","password":"x"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            &format!("/api/dashboard/private-user/login/{sso_only_id}"),
            json!({"email":"a@b.com","password":"x"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Project SLO GET & Global SLO GET (signed HTTP-Redirect)
    let idp_slo_key = SamlSigningKey::generate("idp-slo.example.com")?;
    let sso_slo_id = Uuid::new_v4().to_string();
    app.store.seed_saml_provider(SamlProviderConfig {
        id: sso_slo_id.clone(),
        owner_id: Some(proj_full.clone()),
        name: "SLO SAML".to_string(),
        description: "".to_string(),
        is_enabled: true,
        sign_on_url: "https://idp-slo.example.com/sso".to_string(),
        sign_out_url: Some("https://idp.example.com/slo".to_string()),
        sign_out_of_identity_provider: true,
        issuer_url: "https://idp-slo.example.com".to_string(),
        public_certificate_pem: idp_slo_key.certificate_pem.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let sp_slo = SamlServiceProvider::for_project_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &proj_full,
        &sso_slo_id,
    );
    let (_, signed_slo_url) = ou_auth::saml::SamlSingleLogout::build_logout_request_url(
        sp_slo.single_logout_url.as_deref().ok_or("slo url")?,
        "https://idp-slo.example.com",
        "ProjectSSO",
        &sso_slo_id,
        &ou_auth::saml::SamlNameId {
            value: "master@example.com".to_string(),
            format: None,
            name_qualifier: None,
            sp_name_qualifier: None,
        },
        None,
        &idp_slo_key,
        Utc::now(),
    )?;
    let slo_q = signed_slo_url.split_once('?').map(|(_, q)| q).ok_or("q")?;
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/idp-logout/{proj_full}/{sso_slo_id}?{slo_q}"),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    // Global OIDC with mobile PKCE hand-off!
    let rng = SystemRandom::new();
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng).map_err(|_| "ec")?;
    let okp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())
        .map_err(|_| "kp")?;
    let disc = "https://mob-oidc.example.com/.well-known/openid-configuration";
    app.fetcher.set(
        disc,
        200,
        serde_json::to_vec(&OidcDiscoveryDocument {
            issuer: "https://mob-oidc.example.com".to_string(),
            authorization_endpoint: "https://mob-oidc.example.com/auth".to_string(),
            token_endpoint: "https://mob-oidc.example.com/token".to_string(),
            jwks_uri: "https://mob-oidc.example.com/jwks".to_string(),
            userinfo_endpoint: None,
            id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
            token_endpoint_auth_methods_supported: None,
            end_session_endpoint: None,
            authorization_response_iss_parameter_supported: None,
        })?,
    );
    app.fetcher.set(
        "https://mob-oidc.example.com/jwks",
        200,
        serde_json::to_vec(&es256_jwks(&okp, "mk1"))?,
    );
    let g_oidc_id = Uuid::new_v4().to_string();
    let open_proj = Uuid::new_v4().to_string();
    let open_team = Uuid::new_v4().to_string();
    app.store
        .seed_project(&open_proj, vec![open_team.clone()], None);
    app.store.seed_oidc_provider(OidcProviderConfig {
        id: g_oidc_id.clone(),
        owner_id: None,
        name: "Mobile OIDC".to_string(),
        description: "".to_string(),
        is_enabled: true,
        discovery_url: disc.to_string(),
        issuer_url: "https://mob-oidc.example.com".to_string(),
        authorization_endpoint: "https://mob-oidc.example.com/auth".to_string(),
        client_id: "mcid".to_string(),
        client_secret: "msec".to_string(),
        scopes: "openid email".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![GlobalSsoAttachment {
            project_id: open_proj,
            is_enabled: true,
            valid_team_ids: vec![open_team],
        }],
        sign_out_of_identity_provider: false,
    });

    let ver = "q".repeat(64);
    let ch = sha256_b64url(&ver);
    let mst = "r".repeat(48);
    let (st, hdrs, _) = app
        .get_req(
            &format!("/api/identity/global-oidc/{g_oidc_id}?mobile=true&codeChallenge={ch}&codeChallengeMethod=S256&state={mst}"),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let sc = cookie_header_from_set_cookies(&hdrs);
    let loc = Url::parse(
        hdrs.get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?,
    )?;
    let st_p = loc
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("st")?;
    let nonce_p = loc
        .query_pairs()
        .find(|(k, _)| k == "nonce")
        .map(|(_, v)| v.into_owned())
        .ok_or("n")?;
    let tok = sign_es256_id_token(
        &okp,
        "mk1",
        &json!({
            "iss": "https://mob-oidc.example.com",
            "aud": "mcid",
            "nonce": nonce_p,
            "sub": "msub1",
            "email": "mob-oidc@example.com",
            "email_verified": true,
            "exp": Utc::now().timestamp() + 300,
        }),
    )?;
    app.fetcher.set(
        "https://mob-oidc.example.com/token",
        200,
        serde_json::to_vec(&json!({"id_token": tok}))?,
    );
    let (st, cb_hdrs, _) = app
        .get_req(
            &format!("/api/identity/global-oidc-callback/{g_oidc_id}?code=c1&state={st_p}"),
            &[("cookie", &sc)],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let dl = cb_hdrs
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or("dl")?;
    assert!(dl.starts_with("oneuptime://sso-callback?code="));

    Ok(())
}

// ============================================================================
// E2E Test 6: Exhaustive Router Error, Guard, Cookie, SLO & Edge Branches
// ============================================================================

async fn e2e_router_exhaustive_error_and_edge_branches() -> Result<(), Box<dyn std::error::Error>> {
    let app = TestApp::new(false)?;

    // 1. Auth session failures: missing auth, invalid bearer, cookie-based auth, blocked user
    let (st, _, _) = app.get_req("/api/identity/sessions", &[]).await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = app
        .get_req(
            "/api/identity/sessions",
            &[("authorization", "Bearer bad.jwt.tok")],
        )
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // First account setup token check: wrong setup token fails, right succeeds
    app.store.set_global_settings(GlobalAuthSettings {
        first_account_setup_token: Some("setup-secret".to_string()),
        ..GlobalAuthSettings::default()
    });
    let root = json!({"email":"root@example.com","password": passphrase("Root"),"name":"Root"});
    let (st, _, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"data": root, "miscDataProps": {"setupToken": "wrong"}}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, hdrs, body) = app
        .post_json(
            "/api/identity/signup",
            json!({"data": root, "miscDataProps": {"setupToken": "setup-secret"}}),
            &[("user-agent", "OneUptime-Test-UA/1.0")],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["isMasterAdmin"], true);
    let root_cookies = cookie_header_from_set_cookies(&hdrs);
    let root_token = set_cookie(&hdrs, "user-token")?;

    // Authenticate via user-token cookie instead of Authorization header
    let (st, _, _) = app
        .get_req("/api/identity/sessions", &[("cookie", &root_cookies)])
        .await?;
    assert_eq!(st, StatusCode::OK);

    // Refresh via cookie (no JSON body) & missing refresh token
    let (st, _, _) = app
        .post_json("/api/identity/refresh-token", json!({}), &[])
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, ref_body) = app
        .post_json(
            "/api/identity/refresh-token",
            json!({}),
            &[("cookie", &root_cookies)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let refreshed_rt = ref_body["refreshToken"].as_str().ok_or("rt")?.to_string();

    // Logout using user-token cookie (no user-sign-out cookie)
    let (st, _, _) = app
        .post_json(
            "/api/identity/logout",
            json!({}),
            &[("cookie", &format!("user-token={root_token}"))],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // 2. Primary credential error branches: invalid email signup, unverified user, empty password hash, wrong password, magicLinkToken in verify_primary_credentials
    let (st, _, _) = app
        .post_json(
            "/api/identity/signup",
            json!({"email":"not-an-email","password": passphrase("Root"),"name":"Bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Seed unverified user, empty-password user, blocked user, and normal user
    let salt = PasswordHash::generate_salt();
    let pw_hash = PasswordHash::hash("Password1!", &salt, &app.secret)?;
    let unverified_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: unverified_id.clone(),
            email: "unverified@example.com".to_string(),
            name: "Unv".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: pw_hash.clone(),
            password_salt: Some(salt.clone()),
            is_password_generated: false,
            is_email_verified: false,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: Some("ml-unv".to_string()),
            magic_link_expires_at: None,
        })
        .await?;
    let nopass_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: nopass_id.clone(),
            email: "nopass@example.com".to_string(),
            name: "NoPass".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: true,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let ml_user_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: ml_user_id,
            email: "magiclink@example.com".to_string(),
            name: "MagicLink".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: pw_hash.clone(),
            password_salt: Some(salt.clone()),
            is_password_generated: true,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: Some(hash_link_token(ML_OK, &app.secret)),
            magic_link_expires_at: Some(Utc::now() + ChronoDuration::minutes(15)),
        })
        .await?;
    let blocked_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: blocked_id.clone(),
            email: "blocked@example.com".to_string(),
            name: "Blocked".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: pw_hash.clone(),
            password_salt: Some(salt.clone()),
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: true,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: Some(hash_link_token(ML_BLOCKED, &app.secret)),
            magic_link_expires_at: Some(Utc::now() + ChronoDuration::minutes(15)),
        })
        .await?;

    // Unverified login refused (and mailed a fresh link); an address alone
    // is resent nothing.
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"unverified@example.com","password":"Password1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/resend-verification-email",
            json!({"email":"unverified@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Empty password hash & wrong password
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"nopass@example.com","password":"Password1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/login",
            json!({"email":"root@example.com","password":"WrongPassword!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // A sign-in link: never at /login; at /login-with-magic-link, or again
    // at a second step, while it works, and once.
    let (st, _, _) = app
        .post_json("/api/identity/login", json!({"magicLinkToken": ML_OK}), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    for token in [ML_NOPE, ML_BLOCKED, "not-a-token"] {
        let (st, _, _) = app
            .post_json(
                "/api/identity/verify-totp-auth",
                json!({"magicLinkToken": token}),
                &[],
            )
            .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{token}");
    }
    let magic = "/api/identity/login-with-magic-link";
    let (st, _, _) = app
        .post_json(magic, json!({"magicLinkToken": ML_NOPE}), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    app.store.set_global_settings(GlobalAuthSettings {
        is_sso_required: true,
        ..GlobalAuthSettings::default()
    });
    let (st, _, _) = app
        .post_json(magic, json!({"magicLinkToken": ML_OK}), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    app.store.set_global_settings(GlobalAuthSettings::default());
    let (st, _, _) = app
        .post_json(magic, json!({"magicLinkToken": ML_OK}), &[])
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(magic, json!({"magicLinkToken": ML_OK}), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Blocked user cannot authenticate session or refresh token
    let blocked_sess = app
        .store
        .create_session(&blocked_id, true, None, None)
        .await?;
    let blocked_jwt = ou_auth::crypto_tokens::JsonWebToken::sign_user_login_token(
        &app.state.config.token_signing_key,
        &ou_auth::crypto_tokens::UserSessionClaims {
            user_id: blocked_id.clone(),
            email: "blocked@example.com".to_string(),
            name: "Blocked".to_string(),
            timezone: None,
            is_master_admin: false,
            is_global_login: true,
            session_id: blocked_sess.id.clone(),
            signed_in_at: None,
            last_active_at: None,
        },
        900,
        None,
    )?;
    let (st, _, _) = app
        .get_req(
            "/api/identity/sessions",
            &[("authorization", &format!("Bearer {blocked_jwt}"))],
        )
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = app
        .post_json(
            "/api/identity/refresh-token",
            json!({"refreshToken": blocked_sess.refresh_token}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 3. Invitation, forgot/reset/verify/magic-link error & edge paths
    let (st, _, ans) = app
        .post_json(
            "/api/identity/sign-up-invitation",
            json!({"email":"bad@example.com","token":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ans, json!({ "invitation": null }));
    let (st, _, ans) = app
        .post_json(
            "/api/identity/sign-up-invitation/sso",
            json!({"email":"bad@example.com","token":"bad","projectId":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ans, json!({}));
    // Node answers every invitation SSO sign-in alike, a wrong token included.
    let (st, _, _) = app
        .post_json(
            "/api/identity/invitation-sso-sign-in",
            json!({"token":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);

    // An invitation's own token is no single-use link: answered alike, it
    // confirms nothing.
    let inv_proj = Uuid::new_v4().to_string();
    app.store.seed_invitation(InvitationRecord {
        token: EXISTING_INVITATION.to_string(),
        email: "unverified@example.com".to_string(),
        project_id: inv_proj.clone(),
        team_id: Uuid::new_v4().to_string(),
        accepted: false,
    });
    let (st, _, _) = app
        .post_json(
            "/api/identity/invitation-sso-sign-in",
            json!({ "token": EXISTING_INVITATION }),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    // An account that exists already is never taken over by an invitation.
    let (st, _, ans) = app
        .post_json(
            "/api/identity/sign-up-invitation",
            json!({ "email": "unverified@example.com", "token": EXISTING_INVITATION }),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(ans, json!({ "invitation": null }));

    // Unknown emails on forgot-password / send-magic-link, invalid reset/verify tokens
    app.sends_email();
    let (st, _, _) = app
        .post_json(
            "/api/identity/forgot-password",
            json!({"email":"nobody@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(
            "/api/identity/send-magic-link",
            json!({"email":"nobody@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(
            "/api/identity/reset-password",
            json!({"token":"bad","password":"Password1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json("/api/identity/verify-email", json!({"token":"bad"}), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 4. 2FA / TOTP / Backup codes / WebAuthn / Passkey error branches & browser passkey login
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-totp-auth",
            json!({"email":"root@example.com","password": passphrase("Root"),"code":"123456"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // no totp_secret
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-totp-enrolment",
            json!({"email":"root@example.com","password": passphrase("Root"),"code":"123456"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // no pending_totp_secret
    let root_u = app
        .store
        .find_user_by_email("root@example.com")
        .await?
        .ok_or("root")?;
    for is_verified in [true, false] {
        let secret = generate_totp_secret();
        app.store
            .save_totp_authenticator(TotpAuthenticatorRecord {
                id: Uuid::new_v4().to_string(),
                user_id: root_u.id.clone(),
                name: "Authenticator App".to_string(),
                otp_url: totp_otp_url(&secret, &root_u.email),
                secret,
                is_verified,
            })
            .await?;
    }
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-totp-auth",
            json!({"email":"root@example.com","password": passphrase("Root"),"code":"000000"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-totp-enrolment",
            json!({"email":"root@example.com","password": passphrase("Root"),"code":"000000"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-backup-code",
            json!({"email":"root@example.com","password": passphrase("Root"),"backupCode":"XXXX-YYYY"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // WebAuthn verify errors & non-mobile security-key enrolment options
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-webauthn-auth",
            json!({"email":"root@example.com","password": passphrase("Root"),"credential":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/api/identity/verify-webauthn-auth",
            json!({"email":"root@example.com","password": passphrase("Root"),"credential":{"id":"c","rawId":"c","type":"public-key","response":{"clientDataJSON":"a","authenticatorData":"a","signature":"a"}}}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // expired challenge
                                             // Two-factor authentication is not asked of root, so a password sets none
                                             // up for it; an account that must have a second step, and has none, may.
    let (st, _, refused) = app
        .post_json(
            "/api/identity/security-key-enrolment-options",
            json!({"email":"root@example.com","password": passphrase("Root")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let not_required = "Two factor authentication is not required for this account.";
    assert_eq!(refused, json!({ "message": not_required }));
    let mut required = root_u.clone();
    required.id = Uuid::new_v4().to_string();
    required.email = "second-step@example.com".to_string();
    required.is_master_admin = false;
    required.enable_two_factor_auth = true;
    app.store.upsert_user(required).await?;
    let (st, _, _) = app
        .post_json(
            "/api/identity/security-key-enrolment-options",
            json!({"email":"second-step@example.com","password": passphrase("Root")}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, refused) = app
        .post_json(
            "/api/identity/verify-security-key-enrolment",
            json!({"email":"second-step@example.com","password": passphrase("Root"),"credential":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let bad_credential = "Invalid registration credential.";
    assert_eq!(refused, json!({ "message": bad_credential }));

    // Mobile passkey enrolment options expired & corrupted JSON
    let origin = ("origin", "https://oneuptime.example.com");
    let (st, _, _) = app
        .post_json(
            "/api/identity/mobile-passkey-enrolment-options",
            json!({"handOffId":"missing"}),
            &[origin],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let hand_off_id = "h".repeat(43);
    for unreadable in ["{bad", "[]", r#"{"options":[]}"#] {
        app.challenges
            .set(
                &challenge_keys::mobile_passkey_enrolment(&hand_off_id),
                unreadable.to_string(),
                std::time::Duration::from_secs(60),
            )
            .await?;
        let (st, _, _) = app
            .post_json(
                "/api/identity/mobile-passkey-enrolment-options",
                json!({ "handOffId": hand_off_id }),
                &[origin],
            )
            .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
    }

    // Passkey login error paths + non-mobile browser passkey login!
    let (st, _, _) = app
        .post_json(
            "/api/identity/passkey-login-options",
            json!({"mobileAuth":"bad"}),
            &[origin],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json("/api/identity/passkey-login", json!({}), &[origin])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // missing cookie
    let (st, _, _) = app
        .post_json(
            "/api/identity/passkey-login",
            json!({}),
            &[origin, ("cookie", "oneuptime-passkey-login=expired-id")],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // expired challenge

    // Register a real Ed25519 passkey via /api/user-webauthn/* (testing reauth gate + second cred branch)
    let (_, _, login_b) = app
        .post_json(
            "/api/identity/refresh-token",
            json!({"refreshToken": refreshed_rt}),
            &[],
        )
        .await?;
    let _ = login_b; // previous session was logged out, so issue fresh session directly
    let fresh_sess = app
        .store
        .create_session(&root_u.id, true, None, None)
        .await?;
    let fresh_jwt = ou_auth::crypto_tokens::JsonWebToken::sign_user_login_token(
        &app.state.config.token_signing_key,
        &ou_auth::crypto_tokens::UserSessionClaims {
            user_id: root_u.id.clone(),
            email: root_u.email.clone(),
            name: root_u.name.clone(),
            timezone: None,
            is_master_admin: true,
            is_global_login: true,
            session_id: fresh_sess.id.clone(),
            signed_in_at: None,
            last_active_at: None,
        },
        900,
        None,
    )?;
    let auth_hdr = format!("Bearer {fresh_jwt}");
    // Verify registration refused before reauth (400 + refusalCode)
    let (st, _, reauth_body) = app
        .post_json(
            "/api/user-webauthn/verify-registration",
            json!({}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(reauth_body["refusalCode"], "reauthentication_required");
    assert_eq!(reauth_body["reauthenticationPurpose"], "OwnSignIn");
    app.state
        .challenges
        .set(
            &ou_auth::reauthentication::reauthentication_confirmed_key(&fresh_sess.id),
            json!({ "userId": root_u.id, "confirmedAt": Utc::now().timestamp_millis() })
                .to_string(),
            std::time::Duration::from_secs(600),
        )
        .await?;
    // Invalid registration payload (400)
    let (st, _, _) = app
        .post_json(
            "/api/user-webauthn/verify-registration",
            json!({"credential":"bad"}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Register passkey when user ALREADY has backup codes (covers empty backupCodes branch)
    app.store
        .add_backup_codes(&root_u.id, &["existing-hash".to_string()])
        .await?;
    let (st, _, reg_opts) = app
        .post_json(
            "/api/user-webauthn/generate-registration-options",
            json!({"isPasskey": true}),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let reg_chal = reg_opts["challenge"].as_str().ok_or("chal")?.to_string();
    let rng = SystemRandom::new();
    let ed_pk8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng).map_err(|_| "ed")?;
    let ed_kp =
        aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(ed_pk8.as_ref()).map_err(|_| "ed")?;
    let mut ed_cose = vec![0xa4, 0x01, 0x01, 0x03, 0x27, 0x20, 0x06, 0x21, 0x58, 0x20];
    ed_cose.extend_from_slice(ed_kp.public_key().as_ref());
    let cred_id_raw = b"browser-pk-1";
    let mut reg_ad = Vec::new();
    reg_ad.extend_from_slice(&sha2::Sha256::digest(b"oneuptime.example.com"));
    reg_ad.push(0x45); // UP|UV|AT
    reg_ad.extend_from_slice(&0u32.to_be_bytes());
    reg_ad.extend_from_slice(&[0u8; 16]);
    reg_ad.extend_from_slice(&(cred_id_raw.len() as u16).to_be_bytes());
    reg_ad.extend_from_slice(cred_id_raw);
    reg_ad.extend_from_slice(&ed_cose);
    let reg_cd = serde_json::to_vec(&json!({
        "type": "webauthn.create",
        "challenge": reg_chal,
        "origin": "https://oneuptime.example.com",
    }))?;
    let cred_id_b64 = URL_SAFE_NO_PAD.encode(cred_id_raw);
    let (st, _, reg_res) = app
        .post_json(
            "/api/user-webauthn/verify-registration",
            json!({
                "credential": browser_registration(cred_id_raw, &reg_cd, &reg_ad, &["internal"]),
            }),
            &[("authorization", &auth_hdr)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(reg_res["backupCodes"], json!([]));

    // Browser (non-mobile) passkey login completes with cookies!
    let (st, pk_hdrs, pk_opts) = app
        .post_json("/api/identity/passkey-login-options", json!({}), &[origin])
        .await?;
    assert_eq!(st, StatusCode::OK);
    let pk_cookie = cookie_header_from_set_cookies(&pk_hdrs);
    let pk_chal = pk_opts["options"]["challenge"].as_str().ok_or("pk chal")?;
    let pk_cd = serde_json::to_vec(&json!({
        "type": "webauthn.get",
        "challenge": pk_chal,
        "origin": "https://oneuptime.example.com",
    }))?;
    let mut pk_ad = Vec::new();
    pk_ad.extend_from_slice(&sha2::Sha256::digest(b"oneuptime.example.com"));
    pk_ad.push(0x05); // UP|UV
    pk_ad.extend_from_slice(&1u32.to_be_bytes());
    let mut signed_msg = pk_ad.clone();
    signed_msg.extend_from_slice(&sha2::Sha256::digest(&pk_cd));
    let pk_sig = ed_kp.sign(&signed_msg);
    let (st, _, pk_done) = app
        .post_json(
            "/api/identity/passkey-login",
            json!({
                "credential": browser_assertion(
                    &cred_id_b64,
                    &pk_cd,
                    &pk_ad,
                    pk_sig.as_ref(),
                    Some(root_u.id.as_bytes()),
                ),
            }),
            &[origin, ("cookie", &pk_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(pk_done["_miscData"]["accessToken"].is_string(), "{pk_done}");

    // 5. Provider Sign-In error & existing-user / refused branches: each
    // shown on Node's page, titled as Node's is.
    let page_titled = |answer: (StatusCode, HeaderMap, Vec<u8>), title: &str| {
        let page = String::from_utf8_lossy(&answer.2).into_owned();
        answer.0 == StatusCode::OK && page.contains(&format!("<title> {title} </title>"))
    };
    let expired = "Your sign-in expired.";
    let not_signed_in = "We could not sign you in with Google.";
    let answer = app
        .get_req("/api/identity/google/callback?code=c&state=s", &[])
        .await?;
    assert!(page_titled(answer, expired)); // missing cookie
    let (st, g_hdrs, _) = app.get_req("/api/identity/google/sign-in", &[]).await?;
    assert_eq!(st, StatusCode::FOUND);
    let g_cookie = cookie_header_from_set_cookies(&g_hdrs);
    let g_loc = Url::parse(
        g_hdrs
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?,
    )?;
    let g_state = g_loc
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("st")?;
    let g_nonce = g_loc
        .query_pairs()
        .find(|(k, _)| k == "nonce")
        .map(|(_, v)| v.into_owned())
        .ok_or("n")?;

    let answer = app
        .get_req(
            "/api/identity/google/callback?code=c",
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, expired)); // missing state
    let answer = app
        .get_req(
            "/api/identity/google/callback?code=c&state=wrong",
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, expired)); // mismatch state
    let answer = app
        .get_req(
            &format!("/api/identity/google/callback?state={g_state}"),
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, expired)); // missing code

    // Bad token JSON, missing id_token, bad JWKS, then valid token for blocked user (403) & existing user (303)
    app.fetcher
        .set("https://oauth2.googleapis.com/token", 200, b"{bad".to_vec());
    let answer = app
        .get_req(
            &format!("/api/identity/google/callback?code=c&state={g_state}"),
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, not_signed_in));
    app.fetcher
        .set("https://oauth2.googleapis.com/token", 200, b"{}".to_vec());
    let answer = app
        .get_req(
            &format!("/api/identity/google/callback?code=c&state={g_state}"),
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, not_signed_in));

    let g_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
    let g_blocked_tok = sign_rs256_id_token(
        &g_kp,
        "gk",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-cid",
            "nonce": g_nonce,
            "sub": "g-sub-1",
            "email": "blocked@example.com",
            "email_verified": true,
            "hd": "example.com",
            "exp": Utc::now().timestamp() + 300,
        }),
    )?;
    app.fetcher.set(
        "https://oauth2.googleapis.com/token",
        200,
        serde_json::to_vec(&json!({"id_token": g_blocked_tok}))?,
    );
    app.fetcher.set(
        "https://www.googleapis.com/oauth2/v3/certs",
        200,
        b"{bad".to_vec(),
    );
    let answer = app
        .get_req(
            &format!("/api/identity/google/callback?code=c&state={g_state}"),
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, not_signed_in)); // bad JWKS
    app.fetcher.set(
        "https://www.googleapis.com/oauth2/v3/certs",
        200,
        serde_json::to_vec(&rs256_jwks(&g_kp, "gk"))?,
    );
    let answer = app
        .get_req(
            &format!("/api/identity/google/callback?code=c&state={g_state}"),
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert!(page_titled(answer, "Account blocked.")); // blocked existing user refused!

    // Existing normal user signs in cleanly via Google
    let g_ok_tok = sign_rs256_id_token(
        &g_kp,
        "gk",
        &json!({
            "iss": "https://accounts.google.com",
            "aud": "google-cid",
            "nonce": g_nonce,
            "sub": "g-sub-2",
            "email": "nopass@example.com",
            "email_verified": true,
            "hd": "example.com",
            "exp": Utc::now().timestamp() + 300,
        }),
    )?;
    app.fetcher.set(
        "https://oauth2.googleapis.com/token",
        200,
        serde_json::to_vec(&json!({"id_token": g_ok_tok}))?,
    );
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/google/callback?code=c&state={g_state}"),
            &[("cookie", &g_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);

    // 6. SAML & OIDC 404 / disabled / bad payload / confirmation / governance / mobile expired / SLO edge paths
    let proj_e = Uuid::new_v4().to_string();
    let team_e = Uuid::new_v4().to_string();
    app.store.seed_project(&proj_e, vec![team_e.clone()], None);

    // Project SSO confirmation for a blocked account, and for one whose
    // provider is not the project's any more.
    let provider_c = Uuid::new_v4().to_string();
    for (email, title) in [
        ("blocked@example.com", "Account blocked."),
        ("nopass@example.com", "Single sign-on is not available."),
    ] {
        let user = app
            .store
            .find_user_by_email(email)
            .await?
            .ok_or("confirming user")?;
        let token = Uuid::new_v4().to_string();
        app.store
            .save_email_verification_token(EmailVerificationTokenRecord {
                token: token.clone(),
                user_id: user.id,
                email: user.email,
                expires_at: Utc::now() + ChronoDuration::hours(1),
                created_at: Utc::now(),
            })
            .await?;
        let signature = confirmation_signature(
            &app.state.config.token_signing_key,
            &token,
            "saml",
            &proj_e,
            &provider_c,
        );
        let (st, page) = app
            .post_for_page(
                &format!("/api/identity/sso-sign-in-confirmation/saml/{proj_e}/{provider_c}"),
                json!({"token": token, "signature": signature}),
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        assert!(page.contains(&format!("\"sso-confirmation-title\">{title}</h2>")));
    }

    // Disabled SAML & OIDC providers + 404s across scopes
    let dis_saml = Uuid::new_v4().to_string();
    let idp_kp = RsaKeyPair::generate(KeySize::Rsa2048).map_err(|_| "rsa")?;
    let idp_cert = build_self_signed_rsa_x509_pem(&idp_kp, "idp.edge")?;
    app.store.seed_saml_provider(SamlProviderConfig {
        id: dis_saml.clone(),
        owner_id: Some(proj_e.clone()),
        name: "Disabled".into(),
        description: "".into(),
        is_enabled: false,
        sign_on_url: "https://idp.edge/sso".into(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.edge".into(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let (st, _, _) = app
        .get_req(&format!("/api/identity/sso/{proj_e}/{dis_saml}"), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // A discovery by email asks for an address.
    let (st, _, _) = app
        .get_req(
            "/api/identity/service-provider-login?projectId=x&projectSsoId=missing",
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app.get_req("/api/identity/sso/x/missing", &[]).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_form(
            "/api/identity/idp-login/x/missing",
            &[("SAMLResponse", "AAAA")],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // The list of global providers reads no provider's ID.
    let (st, _, _) = app
        .get_req(
            "/api/identity/global-sso/service-provider-login?globalSsoId=missing",
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app.get_req("/api/identity/global-sso/missing", &[]).await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_form(
            "/api/identity/global-idp-login/missing",
            &[("SAMLResponse", "AAAA")],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .get_req("/api/identity/status-page-sso/x/missing", &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .get_req("/api/identity/dashboard-sso/x/missing", &[])
        .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = app.get_req("/api/identity/form-sso/x/missing", &[]).await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = app
        .post_form(
            "/api/identity/form-idp-login/x/missing",
            &[("SAMLResponse", "AAAA")],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .get_req("/api/identity/global-idp-logout/missing", &[])
        .await?;
    assert_eq!(st, StatusCode::OK);

    // Enabled project SAML: mobile start without PKCE, invalid base64/UTF-8 SAMLResponse,
    // Project SSO NoTeams, Entra objectId mismatch, existing unverified user, expired mobile flow, valid mobile flow
    let en_saml = Uuid::new_v4().to_string();
    app.store.seed_saml_provider(SamlProviderConfig {
        id: en_saml.clone(),
        owner_id: Some(proj_e.clone()),
        name: "Enabled".into(),
        description: "".into(),
        is_enabled: true,
        sign_on_url: "https://idp.edge/sso".into(),
        sign_out_url: Some("https://idp.example.com/slo".to_string()),
        sign_out_of_identity_provider: true,
        issuer_url: "https://idp.edge".into(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![team_e.clone()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/sso/{proj_e}/{en_saml}?mobile=true"),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_e}/{en_saml}"),
            &[("SAMLResponse", "!!!")],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_e}/{en_saml}"),
            &[("SAMLResponse", &STANDARD.encode([0xffu8, 0xfe]))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // Project SAML ACS with expired mobile flow -> redirects to oneuptime://sso-callback?error=...
    let sp_e = SamlServiceProvider::for_project_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &proj_e,
        &en_saml,
    );
    let xml_mob_exp = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.edge",
        &sp_e,
        "mobexp@example.com",
        None,
    )?;
    let (st, exp_h, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_e}/{en_saml}"),
            &[
                ("SAMLResponse", &STANDARD.encode(&xml_mob_exp)),
                ("RelayState", "mobile:badflow"),
            ],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    assert!(exp_h
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|l| l.contains("error=")));

    // Project SAML ACS for existing unverified user (auto-verifies) + mobile flow success!
    let unv2_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: unv2_id,
            email: "unv-sso@example.com".into(),
            name: "UnvSso".into(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: true,
            is_email_verified: false,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let mv = "m".repeat(64);
    let mc = sha256_b64url(&mv);
    let ms = "n".repeat(48);
    let (st, ms_h, _) = app.get_req(
        &format!("/api/identity/sso/{proj_e}/{en_saml}?mobile=true&codeChallenge={mc}&codeChallengeMethod=S256&state={ms}"),
        &[],
    ).await?;
    assert_eq!(st, StatusCode::FOUND);
    let ms_cookie = cookie_header_from_set_cookies(&ms_h);
    let ms_loc = Url::parse(
        ms_h.get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?,
    )?;
    let ms_rs = ms_loc
        .query_pairs()
        .find(|(k, _)| k == "RelayState")
        .map(|(_, v)| v.into_owned())
        .ok_or("rs")?;
    let xml_mob_ok = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.edge",
        &sp_e,
        "unv-sso@example.com",
        Some("11111111-1111-1111-1111-111111111111"),
    )?;
    let (st, ok_h, _) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_e}/{en_saml}"),
            &[
                ("SAMLResponse", &STANDARD.encode(&xml_mob_ok)),
                ("RelayState", &ms_rs),
            ],
            &[("cookie", &ms_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    assert!(ok_h
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|l| l.starts_with("oneuptime://sso-callback?code=")));

    // Project SAML with NO valid teams -> 400 No teams added
    let empty_teams_saml = Uuid::new_v4().to_string();
    app.store.seed_saml_provider(SamlProviderConfig {
        id: empty_teams_saml.clone(),
        owner_id: Some(proj_e.clone()),
        name: "NoTeams".into(),
        description: "".into(),
        is_enabled: true,
        sign_on_url: "https://idp.edge/sso".into(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.edge".into(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    });
    let sp_nt = SamlServiceProvider::for_project_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &proj_e,
        &empty_teams_saml,
    );
    let xml_nt = sign_saml_assertion_xml(
        &idp_kp,
        &idp_cert,
        "https://idp.edge",
        &sp_nt,
        "noteam@example.com",
        None,
    )?;
    let (st, _, body) = app
        .post_form(
            &format!("/api/identity/idp-login/{proj_e}/{empty_teams_saml}"),
            &[("SAMLResponse", &STANDARD.encode(&xml_nt))],
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("No teams added."));

    // Global SAML: blocked user, newcomer refused when disable_sign_up_with_sso=true,
    // and user with no projects -> HTML refusal pages (#14488 #6 & #10)
    let g_restrict_id = Uuid::new_v4().to_string();
    app.store.seed_saml_provider(SamlProviderConfig {
        id: g_restrict_id.clone(),
        owner_id: None,
        name: "GlobalRestrict".into(),
        description: "".into(),
        is_enabled: true,
        sign_on_url: "https://idp.edge/sso".into(),
        sign_out_url: None,
        sign_out_of_identity_provider: false,
        issuer_url: "https://idp.edge".into(),
        public_certificate_pem: idp_cert.clone(),
        signature_method: None,
        digest_method: None,
        default_team_ids: vec![],
        disable_sign_up_with_sso: true,
        global_attachments: vec![GlobalSsoAttachment {
            project_id: Uuid::new_v4().to_string(),
            is_enabled: false,
            valid_team_ids: vec![],
        }],
    });
    let sp_gr = SamlServiceProvider::for_global_sso(
        HttpProtocol::Https,
        "oneuptime.example.com",
        &g_restrict_id,
    );
    for (email, expected_title) in [
        ("blocked@example.com", "Account blocked."),
        ("brandnew-global@example.com", "You need to be invited."),
        ("nopass@example.com", "No project access."),
    ] {
        let xml_g =
            sign_saml_assertion_xml(&idp_kp, &idp_cert, "https://idp.edge", &sp_gr, email, None)?;
        let (st, _, body) = app
            .post_form(
                &format!("/api/identity/global-idp-login/{g_restrict_id}"),
                &[("SAMLResponse", &STANDARD.encode(&xml_g))],
                &[],
            )
            .await?;
        assert_eq!(st, StatusCode::OK);
        assert!(
            String::from_utf8_lossy(&body).contains(expected_title),
            "expected {expected_title} for {email}"
        );
    }

    // OIDC 404s, disabled provider, Sign In Again, mobile without PKCE, callback cookie/state/code errors
    let dis_oidc = Uuid::new_v4().to_string();
    app.store.seed_oidc_provider(OidcProviderConfig {
        id: dis_oidc.clone(),
        owner_id: Some(proj_e.clone()),
        name: "DisOidc".into(),
        description: "".into(),
        is_enabled: false,
        discovery_url: "https://oidc.edge/disc".into(),
        issuer_url: "https://oidc.edge".into(),
        authorization_endpoint: "https://oidc.edge/auth".into(),
        client_id: "c".into(),
        client_secret: "s".into(),
        scopes: "openid email".into(),
        email_claim: "email".into(),
        default_team_ids: vec![],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
        sign_out_of_identity_provider: false,
    });
    let (st, _, _) = app
        .get_req(&format!("/api/identity/oidc/{proj_e}/{dis_oidc}"), &[])
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // A provider whose discovery document cannot be read sends nobody on.
    for (disc, status, body, refusal) in [
        (
            "https://oidc.edge/down",
            500,
            b"{}".to_vec(),
            "OIDC discovery failed with HTTP 500.",
        ),
        (
            "https://oidc.edge/garbled",
            200,
            b"<html>".to_vec(),
            "Invalid OIDC discovery JSON document.",
        ),
    ] {
        app.fetcher.set(
            format!("{disc}/.well-known/openid-configuration"),
            status,
            body,
        );
        let undiscovered = Uuid::new_v4().to_string();
        app.store.seed_oidc_provider(OidcProviderConfig {
            id: undiscovered.clone(),
            owner_id: Some(proj_e.clone()),
            name: "Undiscovered".into(),
            description: "".into(),
            is_enabled: true,
            discovery_url: disc.into(),
            issuer_url: "https://oidc.edge".into(),
            authorization_endpoint: String::new(),
            client_id: "c".into(),
            client_secret: "s".into(),
            scopes: "openid email".into(),
            email_claim: "email".into(),
            default_team_ids: vec![],
            disable_sign_up_with_sso: false,
            global_attachments: vec![],
            sign_out_of_identity_provider: false,
        });
        let (st, _, body) = app
            .get_req(&format!("/api/identity/oidc/{proj_e}/{undiscovered}"), &[])
            .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(String::from_utf8_lossy(&body).contains(refusal));
    }
    let en_oidc = Uuid::new_v4().to_string();
    app.store.seed_oidc_provider(OidcProviderConfig {
        id: en_oidc.clone(),
        owner_id: Some(proj_e.clone()),
        name: "EnOidc".into(),
        description: "".into(),
        is_enabled: true,
        discovery_url: "https://oidc.edge/disc".into(),
        issuer_url: "https://oidc.edge".into(),
        authorization_endpoint: "https://oidc.edge/auth".into(),
        client_id: "c".into(),
        client_secret: "s".into(),
        scopes: "openid email".into(),
        email_claim: "email".into(),
        default_team_ids: vec![team_e.clone()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
        sign_out_of_identity_provider: false,
    });
    let (st, oidc_h, _) = app
        .get_req(
            &format!("/api/identity/oidc/{proj_e}/{en_oidc}?mobile=true&reauthenticate=true"),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::FOUND);
    let oidc_cookie = cookie_header_from_set_cookies(&oidc_h);
    let oidc_loc = Url::parse(
        oidc_h
            .get(header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or("loc")?,
    )?;
    let oidc_state = oidc_loc
        .query_pairs()
        .find(|(k, _)| k == "state")
        .map(|(_, v)| v.into_owned())
        .ok_or("st")?;
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/oidc-callback/{proj_e}/{en_oidc}?code=c&state={oidc_state}"),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // missing cookie
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/oidc-callback/{proj_e}/{en_oidc}?code=c"),
            &[("cookie", &oidc_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // missing state
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/oidc-callback/{proj_e}/{en_oidc}?code=c&state=wrong"),
            &[("cookie", &oidc_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // mismatch state
    let (st, _, _) = app
        .get_req(
            &format!("/api/identity/oidc-callback/{proj_e}/{en_oidc}?state={oidc_state}"),
            &[("cookie", &oidc_cookie)],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST); // missing code

    for refused_uri in [
        "/api/identity/oidc/x/missing",
        "/api/identity/global-oidc/missing",
        "/api/identity/status-page-oidc/x/missing",
        "/api/identity/service-provider-login-oidc?projectId=x&projectOidcId=missing",
        // A callback reads its login session first, and has none here.
        "/api/identity/oidc-callback/x/missing",
        "/api/identity/global-oidc-callback/missing",
        "/api/identity/status-page-oidc-callback/x/missing",
        "/api/identity/dashboard-oidc-callback/x/missing",
        "/api/identity/form-oidc-callback/x/missing",
    ] {
        let (st, _, _) = app.get_req(refused_uri, &[]).await?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{refused_uri}");
    }
    let (st, _, _) = app
        .get_req(
            "/api/identity/global-oidc/service-provider-login?globalOidcId=missing",
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    for not_found_uri in [
        "/api/identity/dashboard-oidc/x/missing",
        "/api/identity/form-oidc/x/missing",
    ] {
        let (st, _, _) = app.get_req(not_found_uri, &[]).await?;
        assert_eq!(
            st,
            StatusCode::NOT_FOUND,
            "expected 404 for {not_found_uri}"
        );
    }

    // 7. Private user auth error & cookie-refresh / sign-out-cookie logout paths
    let (st, _, _) = app
        .post_json(
            "/api/dashboard/private-user/sign-in-methods/missing",
            json!({}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = app
        .post_json(
            "/api/dashboard/private-user/login/missing",
            json!({"email":"a@b.com","password":"x"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let sp_priv_id = Uuid::new_v4().to_string();
    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: sp_priv_id.clone(),
        project_id: sp_priv_id.clone(),
        require_sign_in: true,
        allow_password_sign_in: true,
        public_url: "https://sp-priv.example.com".into(),
        name: "Private Page".to_string(),
        allow_magic_link_sign_in: true,
    });
    let p_salt = PasswordHash::generate_salt();
    let p_hash = PasswordHash::hash("Secret1!", &p_salt, &app.secret)?;
    app.store
        .upsert_private_user(PrivateUserRecord {
            id: Uuid::new_v4().to_string(),
            kind: PrivateResourceKind::StatusPage,
            resource_id: sp_priv_id.clone(),
            project_id: sp_priv_id.clone(),
            email: "pv@example.com".into(),
            password_hash: p_hash,
            password_salt: Some(p_salt),
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    // Unknown user & wrong password
    let (st, _, _) = app
        .post_json(
            "/status-page/login",
            json!({"statusPageId": sp_priv_id, "email":"none@example.com","password":"x"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/status-page/login",
            json!({"statusPageId": sp_priv_id, "email":"pv@example.com","password":"wrong"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    // Valid login -> refresh via cookie -> logout via sign-out cookie
    let (st, pv_h, _) = app
        .post_json(
            "/status-page/login",
            json!({"statusPageId": sp_priv_id, "email":"pv@example.com","password":"Secret1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let pv_cookies = cookie_header_from_set_cookies(&pv_h);
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/refresh-token/{sp_priv_id}"),
            json!({}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/refresh-token/{sp_priv_id}"),
            json!({"refreshToken":"expired"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/refresh-token/{sp_priv_id}"),
            json!({}),
            &[("cookie", &pv_cookies)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/logout/{sp_priv_id}"),
            json!({}),
            &[("cookie", &pv_cookies)],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    // Private forgot/reset/magic-link/exchange errors
    let (st, _, _) = app
        .post_json(
            "/status-page/forgot-password",
            json!({"statusPageId": sp_priv_id, "email":"none@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(
            "/status-page/reset-password",
            json!({"token":"bad","password":"New1!"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            "/status-page/send-magic-link",
            json!({"statusPageId": sp_priv_id, "email":"none@example.com"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/login-with-magic-link/{sp_priv_id}"),
            json!({"token":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _, _) = app
        .post_json(
            &format!("/status-page/exchange-login-code/{sp_priv_id}"),
            json!({"loginCode":"bad"}),
            &[],
        )
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 8. An app with no configured key signs with the installation's own, made and kept in the
    //    database by the first server that needs it (Node's `InstanceSamlSigningKeyService`):
    //    on PostgreSQL the certificate is served and the SLO route signs; a store that keeps
    //    none still answers 404 and 503.
    let mut no_key_cfg = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, &app.secret);
    no_key_cfg.saml_signing_key = None;
    let no_key_state = Arc::new(IdentityAppState::new(
        no_key_cfg,
        app.store.clone(),
        app.challenges.clone(),
        app.fetcher.clone(),
    )?);
    let no_key_router = build_identity_router(no_key_state);
    let resp = no_key_router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/identity/saml-signing-certificate")
                .body(Body::empty())?,
        )
        .await?;
    let keeps_a_key = app.store.postgres().is_some();
    if keeps_a_key {
        assert_eq!(resp.status(), StatusCode::OK);
        let certificate = resp.into_body().collect().await?.to_bytes();
        assert!(String::from_utf8(certificate.to_vec())?.contains("BEGIN CERTIFICATE"));
    } else {
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
    let resp2 = no_key_router
        .oneshot(
            Request::builder()
                .uri(format!("/api/identity/idp-logout/{proj_e}/{en_saml}"))
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(
        resp2.status() == StatusCode::SERVICE_UNAVAILABLE,
        !keeps_a_key,
        "{}",
        resp2.status()
    );

    Ok(())
}

ou_auth::twin_tests!(
    e2e_core_auth_first_account_sessions_totp_invitations_and_reseller,
    e2e_webauthn_security_keys_passkeys_and_mobile_passkey_pkce,
    e2e_all_five_saml_scopes_slo_and_mobile_sso_exchange,
    e2e_all_five_oidc_scopes_google_microsoft_and_private_user_auth,
    e2e_security_guards_fail_closed_and_error_branches,
    e2e_router_exhaustive_error_and_edge_branches,
);
