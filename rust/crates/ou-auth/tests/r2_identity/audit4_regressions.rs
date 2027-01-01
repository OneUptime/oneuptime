//! Regression tests for Audit Round 4 `ou-auth` findings:
//! - `A4-T1-10`: Global SAML/OIDC `HelpAndSupport` custom invite refusal message (`SsoInviteMessageSource`)
//! - `A4-T1-11`: Non-fatal backup-code generation after saving WebAuthn credential
//! - `A4-T1-12`: Dashboard and Form SAML/OIDC provider config validation before redirect
//! - `A4-T3-21`: Live SSO validity check on `/exchange-login-code` and per-resource IP allowlist wording
//! - `A4-T8-13 [ou-auth]`: An invited person's sign-up is refused when the sessions cannot be ended or
//!   the profile cannot be saved, and logs `accept_pending_project_invitations` errors

use crate::common::{saml_provider, App, Idp, TestResult, HOST, ISSUER, SECRET};
use crate::oidc_checks::{Es256, Provider, DISCOVERY, TOKEN};
use async_trait::async_trait;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_ASN1_SIGNING};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{Duration, Utc};
use ou_auth::crypto_tokens::{cookie_names, JsonWebToken, PasswordHash};
use ou_auth::invitation_sso_sign_in::{mint_registration_token, SIGN_UP_INVITATION_PROJECT_KEY};
use ou_auth::oidc::{build_oidc_state_cookie, OidcScope, OidcStateCookiePayload};
use ou_auth::passkeys::{
    challenge_keys, ChallengeStore, InMemoryChallengeStore, StoredWebAuthnCredential,
};
use ou_auth::pg_store::IDENTITY_STORE_UNAVAILABLE_MESSAGE;
use ou_auth::router::{
    build_identity_router, GlobalAuthSettings, IdentityAppState, IdentityStore,
    InMemoryIdentityStore, OidcProviderConfig, PrivateResourceConfig, PrivateResourceDetails,
    PrivateResourceKind, PrivateUserRecord, SamlProviderConfig, SsoInviteMessageSource, UserRecord,
};
use ou_auth::saml::SamlServiceProvider;
use ou_auth::sso_consent::ProviderToConfirm;
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::io;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

#[derive(Debug)]
struct StaticInviteMessage(Option<String>);

#[async_trait]
impl SsoInviteMessageSource for StaticInviteMessage {
    async fn custom_invite_message(&self) -> Option<String> {
        self.0.clone()
    }
}

#[derive(Clone, Default)]
struct LogCapture(Arc<Mutex<Vec<u8>>>);

impl io::Write for LogCapture {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_es256_cose_key(uncompressed_point: &[u8]) -> Vec<u8> {
    let mut cose = vec![0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20];
    cose.extend_from_slice(&uncompressed_point[1..33]);
    cose.extend_from_slice(&[0x22, 0x58, 0x20]);
    cose.extend_from_slice(&uncompressed_point[33..65]);
    cose
}

fn build_webauthn_auth_data(
    rp_id: &str,
    flags: u8,
    sign_count: u32,
    attested_cred: (&[u8], &[u8]),
) -> Vec<u8> {
    let mut out = Sha256::digest(rp_id.as_bytes()).to_vec();
    out.push(flags);
    out.extend_from_slice(&sign_count.to_be_bytes());
    out.extend_from_slice(&[0u8; 16]); // AAGUID
    let (cred_id, cose) = attested_cred;
    out.extend_from_slice(&(cred_id.len() as u16).to_be_bytes());
    out.extend_from_slice(cred_id);
    out.extend_from_slice(cose);
    out
}

fn encode_cbor_bytes(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let n = bytes.len();
    if n < 24 {
        out.push(0x40 | (n as u8));
    } else if n <= 0xff {
        out.push(0x58);
        out.push(n as u8);
    } else {
        out.push(0x59);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    }
    out.extend_from_slice(bytes);
    out
}

fn browser_registration(cred_id: &[u8], client_data: &[u8], auth_data: &[u8]) -> Value {
    // Minimal CBOR map { "fmt": "none", "authData": <bytes>, "attStmt": {} }
    let mut att = vec![
        0xa3, 0x63, b'f', b'm', b't', 0x64, b'n', b'o', b'n', b'e', 0x68, b'a', b'u', b't', b'h',
        b'D', b'a', b't', b'a',
    ];
    att.extend_from_slice(&encode_cbor_bytes(auth_data));
    att.extend_from_slice(&[0x67, b'a', b't', b't', b'S', b't', b'm', b't', 0xa0]);
    json!({
        "id": URL_SAFE_NO_PAD.encode(cred_id),
        "rawId": URL_SAFE_NO_PAD.encode(cred_id),
        "type": "public-key",
        "response": {
            "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data),
            "attestationObject": URL_SAFE_NO_PAD.encode(att),
            "transports": ["internal"],
        },
        "clientExtensionResults": {},
    })
}

/// `A4-T1-10`: Global SSO refusal screens (`invitation_required` and `no_project_access`) render
/// the configured `SsoInviteMessageSource` message on HTML (with safe links) and mobile deep-links,
/// falling back to defaults when `None`.
async fn global_sso_refusal_screens_use_custom_invite_message_source() -> TestResult {
    let custom_text =
        "Contact IT at helpdesk@acme.test or https://it.acme.test/oneuptime.\nSecond line.";
    let app = App::new()?.changed(|state| {
        state.with_sso_invite_message_source(Arc::new(StaticInviteMessage(Some(
            custom_text.to_string(),
        ))))
    })?;
    let idp = Idp::new()?;
    let provider_id = Uuid::new_v4().to_string();
    let mut provider = saml_provider(&provider_id, &idp, &[]);
    provider.owner_id = None;
    provider.disable_sign_up_with_sso = true;
    app.store.seed_saml_provider(provider);

    let sp = SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &provider_id);
    let acs = format!("/api/identity/global-idp-login/{provider_id}");

    // 1. Newcomer refused (`invitation_required`) — Web HTML renders `sso-message-own-words` with links.
    let xml = STANDARD.encode(idp.response(&sp, "newcomer@acme.test")?);
    let (status, _, body) = app.post_form(&acs, &[("SAMLResponse", &xml)]).await?;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body)?;
    assert!(html.contains("You need to be invited."), "{html}");
    assert!(
        html.contains(r#"data-testid="sso-message-own-words""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="mailto:helpdesk@acme.test""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="https://it.acme.test/oneuptime""#),
        "{html}"
    );
    assert!(
        html.contains("<p class=\"break-words\">Second line.</p>"),
        "{html}"
    );

    // 2. Newcomer refused (`invitation_required`) — Mobile receives plain text `errorDescription`.
    let xml_mobile = STANDARD.encode(idp.response(&sp, "mobile-new@acme.test")?);
    let (status, headers, _) = app
        .post_form(
            &acs,
            &[("SAMLResponse", &xml_mobile), ("RelayState", "mobile")],
        )
        .await?;
    assert_eq!(status, StatusCode::FOUND);
    let location = headers
        .get(header::LOCATION)
        .and_then(|v| v.to_str().ok())
        .ok_or("missing mobile Location")?;
    assert!(location.contains("error=invitation_required"), "{location}");
    let parsed_loc = url::Url::parse(location)?;
    let desc = parsed_loc
        .query_pairs()
        .find(|(k, _)| k == "errorDescription")
        .map(|(_, v)| v.into_owned())
        .ok_or("missing errorDescription")?;
    assert_eq!(desc, custom_text);

    // 3. Existing verified user with zero project memberships (`no_project_access`) — uses custom message.
    let orphan_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: orphan_id,
            email: "orphan@acme.test".to_string(),
            name: "Orphan".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: "h".to_string(),
            password_salt: Some("s".to_string()),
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
    let xml_orphan = STANDARD.encode(idp.response(&sp, "orphan@acme.test")?);
    let (status, _, body) = app
        .post_form(&acs, &[("SAMLResponse", &xml_orphan)])
        .await?;
    assert_eq!(status, StatusCode::OK);
    let html = String::from_utf8(body)?;
    assert!(html.contains("No project access."), "{html}");
    assert!(
        html.contains(r#"data-testid="sso-message-own-words""#),
        "{html}"
    );
    assert!(
        html.contains(r#"href="mailto:helpdesk@acme.test""#),
        "{html}"
    );

    // 4. Without a custom source, defaults render the plain single-sentence `<p>`.
    let default_app = App::new()?;
    let default_provider_id = Uuid::new_v4().to_string();
    let mut default_provider = saml_provider(&default_provider_id, &idp, &[]);
    default_provider.owner_id = None;
    default_provider.disable_sign_up_with_sso = true;
    default_app.store.seed_saml_provider(default_provider);
    let default_sp =
        SamlServiceProvider::for_global_sso(HttpProtocol::Https, HOST, &default_provider_id);
    let default_xml = STANDARD.encode(idp.response(&default_sp, "default@acme.test")?);
    let (status, _, body) = default_app
        .post_form(
            &format!("/api/identity/global-idp-login/{default_provider_id}"),
            &[("SAMLResponse", &default_xml)],
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    let default_html = String::from_utf8(body)?;
    assert!(
        !default_html.contains("sso-message-own-words"),
        "{default_html}"
    );
    assert!(
        default_html.contains("You must be invited to a project on this OneUptime instance"),
        "{default_html}"
    );
    Ok(())
}

/// `A4-T1-11`: Backup-code generation errors after saving a WebAuthn credential are logged and
/// non-fatal, returning `200 OK` with `"backupCodes": []` and keeping the saved credential.
#[tokio::test]
async fn webauthn_verify_registration_is_non_fatal_when_backup_codes_fail() -> TestResult {
    let app = App::new()?;
    let (status, headers, signup) = app
        .post(
            "/api/identity/signup",
            json!({
                "email": "webauthn-nonfatal@example.com",
                "password": "Very-Strong-Passkey-Password-42!",
                "name": "Passkey User"
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{signup}");
    let user_id = signup["_id"].as_str().ok_or("user id")?.to_string();
    let cookie = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|c| c.starts_with("user-token="))
        .and_then(|c| c.split(';').next())
        .and_then(|kv| kv.strip_prefix("user-token="))
        .ok_or("missing user-token cookie")?
        .to_string();
    let auth_header = format!("Bearer {cookie}");
    let sessions = app.store.list_user_sessions(&user_id).await?;
    app.state
        .challenges
        .set(
            &ou_auth::reauthentication::reauthentication_confirmed_key(&sessions[0].id),
            json!({ "userId": user_id, "confirmedAt": Utc::now().timestamp_millis() }).to_string(),
            std::time::Duration::from_secs(600),
        )
        .await?;

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/user-webauthn/generate-registration-options")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::from(json!({ "isPasskey": true }).to_string()))?;
    let (st, _, raw) = app.send(req).await?;
    assert_eq!(st, StatusCode::OK);
    let opts: Value = serde_json::from_slice(&raw)?;
    let challenge = opts["challenge"].as_str().ok_or("challenge")?;

    let rng = SystemRandom::new();
    let pkcs8 =
        EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng).map_err(|_| "ecdsa")?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())
        .map_err(|_| "kp")?;
    let cose = encode_es256_cose_key(kp.public_key().as_ref());
    let cred_raw = b"nonfatal-passkey-01";
    let client_data = serde_json::to_vec(&json!({
        "type": "webauthn.create",
        "challenge": challenge,
        "origin": format!("https://{HOST}"),
    }))?;
    let auth_data = build_webauthn_auth_data(HOST, 0x01 | 0x04 | 0x40, 1, (cred_raw, &cose));

    // Cause backup_codes_if_none to fail AFTER the WebAuthn credential is saved.
    app.store.simulate_backup_code_outage(true);
    let verify_req = Request::builder()
        .method(Method::POST)
        .uri("/api/user-webauthn/verify-registration")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, &auth_header)
        .body(Body::from(
            json!({
                "name": "YubiKey",
                "credential": browser_registration(cred_raw, &client_data, &auth_data),
            })
            .to_string(),
        ))?;
    let (st, _, raw) = app.send(verify_req).await?;
    let body: Value = serde_json::from_slice(&raw)?;
    assert_eq!(
        st,
        StatusCode::OK,
        "must succeed despite backup code failure: {body}"
    );
    assert_eq!(body["backupCodes"], json!([]));

    // Credential was persisted.
    let creds = app.store.list_webauthn_credentials(&user_id).await?;
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0].name, "YubiKey");
    Ok(())
}

/// `A4-T1-12`: Dashboard and Form SAML/OIDC start routes validate provider configuration
/// (`signOnURL`, `discoveryURL`, `clientId`, `clientSecret`) before redirecting.
async fn dashboard_and_form_sso_start_routes_validate_provider_config() -> TestResult {
    let app = App::new()?;
    let project_id = Uuid::new_v4().to_string();

    for (kind, slug) in [
        (PrivateResourceKind::Dashboard, "dashboard"),
        (PrivateResourceKind::Form, "form"),
    ] {
        let resource_id = Uuid::new_v4().to_string();
        app.store.seed_private_resource(PrivateResourceConfig {
            kind,
            resource_id: resource_id.clone(),
            project_id: project_id.clone(),
            require_sign_in: true,
            allow_password_sign_in: true,
            allow_magic_link_sign_in: false,
            public_url: format!("https://{HOST}/{slug}/{resource_id}"),
            name: format!("Test {slug}"),
        });

        // What its visitor reads of a provider that lacks something: whom to ask, and where.
        let lacks = |provider: &str, part: &str, it: &str| {
            json!(format!("This {provider} provider has no {part}. Ask the {slug}'s team to add {it} on the {slug}'s Single Sign-On page."))
        };

        // 1. SAML provider missing sign_on_url -> 400 BadData before redirect.
        let saml_id = Uuid::new_v4().to_string();
        app.store.seed_saml_provider(SamlProviderConfig {
            id: saml_id.clone(),
            owner_id: Some(resource_id.clone()),
            name: "Broken SAML".to_string(),
            description: String::new(),
            is_enabled: true,
            sign_on_url: String::new(),
            sign_out_url: None,
            sign_out_of_identity_provider: false,
            issuer_url: ISSUER.to_string(),
            public_certificate_pem: String::new(),
            signature_method: None,
            digest_method: None,
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            global_attachments: Vec::new(),
        });
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/api/identity/{slug}-sso/{resource_id}/{saml_id}"))
            .header(header::HOST, HOST)
            .body(Body::empty())?;
        let (st, _, raw) = app.send(req).await?;
        let body: Value = serde_json::from_slice(&raw)?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{slug} SAML: {body}");
        assert_eq!(
            body["message"],
            lacks("single sign-on", "Sign On URL", "it")
        );

        // 2. OIDC provider missing discovery_url -> 400 BadData before redirect/discovery.
        let oidc_no_disc = Uuid::new_v4().to_string();
        app.store.seed_oidc_provider(OidcProviderConfig {
            id: oidc_no_disc.clone(),
            owner_id: Some(resource_id.clone()),
            name: "No Discovery".to_string(),
            description: String::new(),
            is_enabled: true,
            discovery_url: String::new(),
            issuer_url: ISSUER.to_string(),
            authorization_endpoint: "https://idp.example.com/authorize".to_string(),
            client_id: "cid".to_string(),
            client_secret: "csec".to_string(),
            scopes: "openid email".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider: false,
            global_attachments: Vec::new(),
        });
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!(
                "/api/identity/{slug}-oidc/{resource_id}/{oidc_no_disc}"
            ))
            .header(header::HOST, HOST)
            .body(Body::empty())?;
        let (st, _, raw) = app.send(req).await?;
        let body: Value = serde_json::from_slice(&raw)?;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "{slug} OIDC no discovery: {body}"
        );
        assert_eq!(
            body["message"],
            lacks("OpenID Connect", "Discovery URL", "it")
        );

        // 3. OIDC provider missing client_secret -> 400 BadData before redirect/discovery.
        let oidc_no_secret = Uuid::new_v4().to_string();
        app.store.seed_oidc_provider(OidcProviderConfig {
            id: oidc_no_secret.clone(),
            owner_id: Some(resource_id.clone()),
            name: "No Secret".to_string(),
            description: String::new(),
            is_enabled: true,
            discovery_url: "https://idp.example.com/.well-known/openid-configuration".to_string(),
            issuer_url: ISSUER.to_string(),
            authorization_endpoint: "https://idp.example.com/authorize".to_string(),
            client_id: "cid".to_string(),
            client_secret: String::new(),
            scopes: "openid email".to_string(),
            email_claim: "email".to_string(),
            default_team_ids: Vec::new(),
            disable_sign_up_with_sso: false,
            sign_out_of_identity_provider: false,
            global_attachments: Vec::new(),
        });
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!(
                "/api/identity/{slug}-oidc/{resource_id}/{oidc_no_secret}"
            ))
            .header(header::HOST, HOST)
            .body(Body::empty())?;
        let (st, _, raw) = app.send(req).await?;
        let body: Value = serde_json::from_slice(&raw)?;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{slug} OIDC no secret: {body}");
        assert_eq!(
            body["message"],
            lacks("OpenID Connect", "client ID or client secret", "them")
        );
    }

    Ok(())
}

/// `A4-T3-21`: `/exchange-login-code/:statuspageid` verifies live SSO validity before issuing
/// session cookies, and `sign_in_resource` returns per-resource IP allowlist wording.
async fn status_page_exchange_code_checks_sso_validity_and_ip_allowlist_wording() -> TestResult {
    let app = App::new()?;
    let idp = Idp::new()?;
    let project_id = Uuid::new_v4().to_string();
    let sp_id = Uuid::new_v4().to_string();
    let provider_id = Uuid::new_v4().to_string();

    app.store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: sp_id.clone(),
        project_id: project_id.clone(),
        require_sign_in: true,
        allow_password_sign_in: false,
        allow_magic_link_sign_in: false,
        public_url: format!("https://{HOST}/status-page/{sp_id}"),
        name: "Acme Status".to_string(),
    });
    let mut provider = saml_provider(&provider_id, &idp, &[]);
    provider.owner_id = Some(sp_id.clone());
    app.store.seed_saml_provider(provider.clone());

    let sp =
        SamlServiceProvider::for_status_page_sso(HttpProtocol::Https, HOST, &sp_id, &provider_id);
    let acs = format!("/api/identity/status-page-idp-login/{sp_id}/{provider_id}");
    let exchange_uri = format!("/status-page/exchange-login-code/{sp_id}");

    let issue_code = |email: &str| {
        let app = &app;
        let idp = &idp;
        let sp = &sp;
        let acs = &acs;
        let email = email.to_string();
        async move {
            let xml = STANDARD.encode(idp.response(sp, &email)?);
            let (st, hdrs, _) = app.post_form(acs, &[("SAMLResponse", &xml)]).await?;
            assert_eq!(st, StatusCode::FOUND);
            let loc = hdrs
                .get(header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .ok_or("no Location")?;
            crate::common::query_value(loc, "loginCode")
        }
    };

    // 1. Disabling the provider after code issuance makes `/exchange-login-code` refuse!
    let code_disabled = issue_code("reader1@acme.test").await?;
    provider.is_enabled = false;
    app.store.seed_saml_provider(provider.clone());
    let (st, hdrs, body) = app
        .post(&exchange_uri, json!({ "loginCode": code_disabled }))
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("Sign-in code is invalid or expired.")
    );
    assert!(
        hdrs.get(header::SET_COOKIE).is_none(),
        "refused exchange must not issue session cookies"
    );

    // Re-enable provider: live code succeeds, while a non-SSO code on SSO-only page is refused.
    provider.is_enabled = true;
    app.store.seed_saml_provider(provider.clone());
    let _code_user2 = issue_code("reader2@acme.test").await?;
    let (st_ok, _, _) = app
        .post(
            &exchange_uri,
            json!({ "loginCode": issue_code("reader3@acme.test").await? }),
        )
        .await?;
    assert_eq!(st_ok, StatusCode::OK);

    let raw_user = app
        .store
        .find_private_user_by_email(PrivateResourceKind::StatusPage, &sp_id, "reader2@acme.test")
        .await?
        .ok_or("reader2")?;
    let non_sso_code = Uuid::new_v4().to_string();
    app.state
        .challenges
        .set(
            &format!(
                "private-login-code-{:?}-{sp_id}-{non_sso_code}",
                PrivateResourceKind::StatusPage
            ),
            json!({ "userId": raw_user.id, "issuedAt": Utc::now().to_rfc3339() }).to_string(),
            std::time::Duration::from_secs(60),
        )
        .await?;
    let (st, hdrs, body) = app
        .post(&exchange_uri, json!({ "loginCode": non_sso_code }))
        .await?;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        json!("Sign-in code is invalid or expired.")
    );
    assert!(hdrs.get(header::SET_COOKIE).is_none());

    // 2. Per-resource IP allowlist error wording (StatusPage, Dashboard, Form — with and without IP).
    for (kind, path_fn, with_ip_msg, without_ip_msg) in [
        (
            PrivateResourceKind::StatusPage,
            (|_id: &str| "/status-page/login".to_string()) as fn(&str) -> String,
            "Your IP address 198.51.100.42 is blocked from accessing this status page.",
            "Unable to verify IP address for status page access.",
        ),
        (
            PrivateResourceKind::Dashboard,
            (|id: &str| format!("/api/dashboard/private-user/sign-in-methods/{id}"))
                as fn(&str) -> String,
            "Your IP address 198.51.100.42 is blocked from accessing this dashboard.",
            "Unable to verify IP address for dashboard access.",
        ),
        (
            PrivateResourceKind::Form,
            (|id: &str| format!("/api/form/private-user/sign-in-methods/{id}"))
                as fn(&str) -> String,
            "This form can only be opened from an allowed network.",
            "This form can only be opened from an allowed network.",
        ),
    ] {
        let rid = Uuid::new_v4().to_string();
        app.store
            .seed_private_resource_details(PrivateResourceDetails {
                config: PrivateResourceConfig {
                    kind,
                    resource_id: rid.clone(),
                    project_id: project_id.clone(),
                    require_sign_in: true,
                    allow_password_sign_in: true,
                    allow_magic_link_sign_in: false,
                    public_url: format!("https://{HOST}/r/{rid}"),
                    name: "IP Restricted".to_string(),
                },
                is_archived: false,
                has_master_password: false,
                ip_allowlist: vec!["203.0.113.0/24".to_string()],
                logo_url: None,
                smtp_config_id: None,
            });

        for (ip_hdr, expected_msg) in [(Some("198.51.100.42"), with_ip_msg), (None, without_ip_msg)]
        {
            let mut req_builder = Request::builder().header(header::HOST, HOST);
            if let Some(ip) = ip_hdr {
                req_builder = req_builder.header("x-forwarded-for", ip);
            }
            let req = if kind == PrivateResourceKind::StatusPage {
                req_builder
                    .method(Method::POST)
                    .uri(path_fn(&rid))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(
                        json!({
                            "data": {
                                "statusPageId": rid,
                                "email": "visitor@acme.test",
                                "password": "Some-Password-42!"
                            }
                        })
                        .to_string(),
                    ))?
            } else {
                req_builder
                    .method(Method::POST)
                    .uri(path_fn(&rid))
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from("{}"))?
            };
            let (st, _, raw) = app.send(req).await?;
            let body: Value = serde_json::from_slice(&raw)?;
            assert_eq!(st, StatusCode::FORBIDDEN, "{kind:?} ip={ip_hdr:?}: {body}");
            assert_eq!(
                body["message"],
                json!(expected_msg),
                "{kind:?} ip={ip_hdr:?}"
            );
        }
    }

    Ok(())
}

/// `A4-T3-21` (in-memory): `signInsEndedAt > issued_at` refuses `/exchange-login-code`.
#[tokio::test]
async fn exchange_login_code_refuses_code_issued_before_provider_sign_ins_ended() -> TestResult {
    let store = Arc::new(InMemoryIdentityStore::new());
    let challenges = Arc::new(InMemoryChallengeStore::new());
    let config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let state = Arc::new(IdentityAppState::new(
        config,
        store.clone(),
        challenges.clone(),
        Arc::new(crate::common::NoFetcher),
    )?);
    let router = build_identity_router(state);

    let sp_id = Uuid::new_v4().to_string();
    let provider_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    store.seed_private_resource(PrivateResourceConfig {
        kind: PrivateResourceKind::StatusPage,
        resource_id: sp_id.clone(),
        project_id: Uuid::new_v4().to_string(),
        require_sign_in: true,
        allow_password_sign_in: false,
        allow_magic_link_sign_in: false,
        public_url: format!("https://{HOST}/status-page/{sp_id}"),
        name: "Ended SSO".to_string(),
    });
    let idp = Idp::new()?;
    let mut provider = saml_provider(&provider_id, &idp, &[]);
    provider.owner_id = Some(sp_id.clone());
    store.seed_saml_provider(provider);
    store
        .upsert_private_user(PrivateUserRecord {
            id: user_id.clone(),
            kind: PrivateResourceKind::StatusPage,
            resource_id: sp_id.clone(),
            project_id: Uuid::new_v4().to_string(),
            email: "ended@acme.test".to_string(),
            password_hash: String::new(),
            password_salt: None,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;

    let code = Uuid::new_v4().to_string();
    let issued_at = Utc::now() - Duration::seconds(30);
    challenges
        .set(
            &format!(
                "private-login-code-{:?}-{sp_id}-{code}",
                PrivateResourceKind::StatusPage
            ),
            json!({
                "userId": user_id,
                "ssoBinding": { "method": "Saml", "provider_id": provider_id },
                "issuedAt": issued_at.to_rfc3339(),
            })
            .to_string(),
            std::time::Duration::from_secs(300),
        )
        .await?;
    // Admin ends all sign-ins for this provider AFTER issued_at.
    store.set_provider_sign_ins_ended_at(&provider_id, Utc::now());

    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/status-page/exchange-login-code/{sp_id}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "loginCode": code }).to_string()))?;
    let resp = router.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(resp.headers().get(header::SET_COOKIE).is_none());
    Ok(())
}

/// `A4-T8-13 [ou-auth]`: an invited person whose sign-up could not end their account's sessions
/// is told to try again, and can: the account has no password yet, and the link still works.
async fn an_invited_persons_sign_up_is_done_completely_or_not_at_all() -> TestResult {
    let app = App::new()?;
    let project_id = Uuid::new_v4().to_string();
    let user_id = Uuid::new_v4().to_string();
    app.store.set_global_settings(GlobalAuthSettings {
        disable_signup: true,
        ..GlobalAuthSettings::default()
    });
    app.store
        .upsert_user(UserRecord {
            id: user_id.clone(),
            email: "claim-fail@acme.test".to_string(),
            name: String::new(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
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
    let reg_token =
        mint_registration_token(app.store.as_ref(), &user_id, "claim-fail@acme.test").await?;
    let before = serde_json::to_value(app.account("claim-fail@acme.test").await?)?;
    let form = json!({
        "data": {
            "email": "claim-fail@acme.test",
            "name": "Claimed User",
            "password": "Very-Strong-Claim-Password-42!",
        },
        "miscDataProps": {
            "registrationToken": reg_token,
            SIGN_UP_INVITATION_PROJECT_KEY: project_id,
        }
    });
    app.store.simulate_session_revocation_outage(true);
    let (status, _, body) = app.post("/api/identity/signup", form.clone()).await?;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["message"], IDENTITY_STORE_UNAVAILABLE_MESSAGE);
    let after = serde_json::to_value(app.account("claim-fail@acme.test").await?)?;
    assert_eq!(after, before);

    app.store.simulate_session_revocation_outage(false);
    let (status, _, body) = app.post("/api/identity/signup", form).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let claimed = app.account("claim-fail@acme.test").await?;
    assert!(!claimed.password_hash.is_empty() && claimed.is_email_verified);
    let link = app.store.find_email_verification_token(&reg_token).await?;
    assert!(link.is_none(), "{link:?}");
    Ok(())
}

ou_auth::twin_tests!(an_invited_persons_sign_up_is_done_completely_or_not_at_all);

/// `A4-T8-13 [ou-auth]`: Signup account claim propagates `update_user_signup_profile` failures
/// and logs (without failing signup) when `accept_pending_project_invitations` fails.
#[tokio::test]
async fn signup_account_claim_propagates_profile_error_and_logs_invitation_error() -> TestResult {
    let mem = Arc::new(InMemoryIdentityStore::new());
    let user_id = Uuid::new_v4().to_string();
    mem.upsert_user(UserRecord {
        id: user_id.clone(),
        email: "profile-fail@acme.test".to_string(),
        name: String::new(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: String::new(),
        password_salt: None,
        is_password_generated: false,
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
    let reg_token =
        mint_registration_token(mem.as_ref(), &user_id, "profile-fail@acme.test").await?;
    mem.simulate_signup_profile_outage(true);

    let config = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let state = Arc::new(IdentityAppState::new(
        config,
        mem.clone(),
        Arc::new(InMemoryChallengeStore::new()),
        Arc::new(crate::common::NoFetcher),
    )?);
    let router = build_identity_router(state);

    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/signup")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "data": {
                    "email": "profile-fail@acme.test",
                    "name": "Claimed User",
                    "companyName": "Acme Corp",
                    "password": "Very-Strong-Claim-Password-42!",
                },
                "miscDataProps": {
                    "registrationToken": reg_token,
                }
            })
            .to_string(),
        ))?;
    let resp = router.clone().oneshot(req).await?;
    assert_eq!(
        resp.status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "update_user_signup_profile failure must propagate on account claim"
    );
    let unclaimed = mem.find_user_by_id(&user_id).await?.ok_or("no account")?;
    assert!(unclaimed.password_hash.is_empty());
    assert!(mem
        .find_email_verification_token(&reg_token)
        .await?
        .is_some());

    // Now verify `accept_pending_project_invitations` error is logged via tracing::error!
    // while signup still completes (matching Node's SignUpInvitation.acceptForClaimedAccount).
    let user2_id = Uuid::new_v4().to_string();
    mem.upsert_user(UserRecord {
        id: user2_id.clone(),
        email: "invite-log@acme.test".to_string(),
        name: String::new(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: String::new(),
        password_salt: None,
        is_password_generated: false,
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
    let reg_token2 =
        mint_registration_token(mem.as_ref(), &user2_id, "invite-log@acme.test").await?;
    mem.simulate_signup_profile_outage(false);
    mem.simulate_invitation_accept_outage(true);

    let captured = LogCapture::default();
    let writer = captured.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);

    let req2 = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/signup")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(
            json!({
                "data": {
                    "email": "invite-log@acme.test",
                    "name": "Invited User",
                    "password": "Very-Strong-Claim-Password-42!",
                },
                "miscDataProps": {
                    "registrationToken": reg_token2,
                    SIGN_UP_INVITATION_PROJECT_KEY: Uuid::new_v4().to_string(),
                }
            })
            .to_string(),
        ))?;
    let resp2 = router.oneshot(req2).await?;
    assert_eq!(resp2.status(), StatusCode::OK);
    let logs = String::from_utf8_lossy(&captured.0.lock()).into_owned();
    assert!(
        logs.contains("Failed to accept project invitations for claimed account"),
        "expected tracing::error! log on invitation acceptance failure, got: {logs}"
    );
    Ok(())
}

/// Status Page SAML start/ACS, OIDC start/callback, `exchange-login-code`,
/// `refresh-token`, and magic-link routes enforce `sign_in_resource` gates
/// (IP allowlist, archived state, public mode, and master-password mode), while
/// preserving the master-password `{}` refresh fallback when active and IP-allowed.
async fn status_page_sso_oidc_exchange_and_refresh_enforce_sign_in_resource_gates() -> TestResult {
    let idp_oidc = Arc::new(Provider::default());
    let key = Es256::new(&idp_oidc)?;
    let app = App::with_fetcher(
        AuthConfig::new(HOST, HttpProtocol::Https, SECRET),
        idp_oidc.clone(),
    )?;
    let idp_saml = Idp::new()?;

    let sp_id = Uuid::new_v4().to_string();
    let project_id = Uuid::new_v4().to_string();
    let saml_id = Uuid::new_v4().to_string();
    let oidc_id = Uuid::new_v4().to_string();
    let public_url = format!("https://{HOST}/status-page/{sp_id}");

    let base_details = PrivateResourceDetails {
        config: PrivateResourceConfig {
            kind: PrivateResourceKind::StatusPage,
            resource_id: sp_id.clone(),
            project_id: project_id.clone(),
            require_sign_in: true,
            allow_password_sign_in: true,
            allow_magic_link_sign_in: true,
            public_url: public_url.clone(),
            name: "Gated Status".to_string(),
        },
        is_archived: false,
        has_master_password: false,
        ip_allowlist: vec!["203.0.113.0/24".to_string()],
        logo_url: None,
        smtp_config_id: None,
    };
    app.store
        .seed_private_resource_details(base_details.clone());

    let mut sp_saml = saml_provider(&saml_id, &idp_saml, &[]);
    sp_saml.owner_id = Some(sp_id.clone());
    app.store.seed_saml_provider(sp_saml);
    app.store.seed_oidc_provider(OidcProviderConfig {
        id: oidc_id.clone(),
        owner_id: Some(sp_id.clone()),
        name: "SP OIDC".to_string(),
        description: String::new(),
        is_enabled: true,
        discovery_url: DISCOVERY.to_string(),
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
    });

    let user = PrivateUserRecord {
        id: Uuid::new_v4().to_string(),
        kind: PrivateResourceKind::StatusPage,
        resource_id: sp_id.clone(),
        project_id: project_id.clone(),
        email: "existing-sp@example.com".to_string(),
        password_hash: String::new(),
        password_salt: None,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    app.store.upsert_private_user(user.clone()).await?;
    let session = app
        .store
        .create_private_session(PrivateResourceKind::StatusPage, &sp_id, &user.id)
        .await?;
    let refresh_cookie = format!(
        "{}={}",
        cookie_names::status_page_refresh_token_cookie(&sp_id),
        session.refresh_token
    );

    let mp_pwv = ou_crypto::credential_version_tag(
        app.state.config.token_signing_key.active_key(),
        "status-page-master-password-v1",
        &sp_id,
        "seeded-master-password",
    );
    let mut mp_payload = Map::new();
    mp_payload.insert("statusPageId".to_string(), json!(sp_id));
    mp_payload.insert("type".to_string(), json!("status-page-master-password"));
    mp_payload.insert("pwv".to_string(), json!(mp_pwv));
    let mp_jwt = JsonWebToken::sign_json_payload(
        &app.state.config.token_signing_key,
        mp_payload,
        3600,
        None,
    )?;
    let master_cookie = format!(
        "{}={mp_jwt}",
        cookie_names::status_page_master_password_cookie(&sp_id)
    );
    let mut legacy_mp_payload = Map::new();
    legacy_mp_payload.insert("statusPageId".to_string(), json!(sp_id));
    legacy_mp_payload.insert("type".to_string(), json!("status-page-master-password"));
    let legacy_mp_jwt = JsonWebToken::sign_json_payload(
        &app.state.config.token_signing_key,
        legacy_mp_payload,
        3600,
        None,
    )?;
    let legacy_master_cookie = format!(
        "{}={legacy_mp_jwt}",
        cookie_names::status_page_master_password_cookie(&sp_id)
    );

    let login_code = Uuid::new_v4().to_string();
    let challenge_key = format!(
        "private-login-code-{:?}-{sp_id}-{login_code}",
        PrivateResourceKind::StatusPage
    );
    app.state
        .challenges
        .set(
            &challenge_key,
            user.id.clone(),
            std::time::Duration::from_secs(300),
        )
        .await?;

    let sp = SamlServiceProvider::for_status_page_sso(HttpProtocol::Https, HOST, &sp_id, &saml_id);

    for (case, archived, require_sign_in, master_pw, ip, expected_status) in [
        (
            "blocked_ip",
            false,
            true,
            false,
            "198.51.100.42",
            StatusCode::FORBIDDEN,
        ),
        (
            "archived",
            true,
            true,
            false,
            "203.0.113.9",
            StatusCode::BAD_REQUEST,
        ),
        (
            "public",
            false,
            false,
            false,
            "203.0.113.9",
            StatusCode::BAD_REQUEST,
        ),
        (
            "master_password",
            false,
            false,
            true,
            "203.0.113.9",
            StatusCode::BAD_REQUEST,
        ),
    ] {
        let mut details = base_details.clone();
        details.is_archived = archived;
        details.config.require_sign_in = require_sign_in;
        details.has_master_password = master_pw;
        app.store.seed_private_resource_details(details);

        // 1. SAML start
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/api/identity/status-page-sso/{sp_id}/{saml_id}"))
            .header(header::HOST, HOST)
            .header("x-forwarded-for", ip)
            .body(Body::empty())?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} saml start");

        // 2. SAML ACS (must not JIT-provision private user)
        let saml_email = format!("saml-{case}@example.com");
        let saml_b64 = STANDARD.encode(idp_saml.response(&sp, &saml_email)?);
        let form_body = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("SAMLResponse", &saml_b64)
            .finish();
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/identity/status-page-idp-login/{sp_id}/{saml_id}"
            ))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .header("x-forwarded-for", ip)
            .body(Body::from(form_body))?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} saml acs");
        assert!(
            app.store
                .find_private_user_by_email(PrivateResourceKind::StatusPage, &sp_id, &saml_email)
                .await?
                .is_none(),
            "{case} saml acs must not JIT-provision"
        );

        // 3. OIDC start
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!("/api/identity/status-page-oidc/{sp_id}/{oidc_id}"))
            .header(header::HOST, HOST)
            .header("x-forwarded-for", ip)
            .body(Body::empty())?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} oidc start");

        // 4. OIDC callback (must clear state cookie and not JIT-provision)
        let oidc_email = format!("oidc-{case}@example.com");
        let state_payload = OidcStateCookiePayload {
            state: format!("st-{case}"),
            nonce: Uuid::new_v4().to_string(),
            code_verifier: "v".repeat(43),
            is_mobile: false,
            mobile_flow_id: None,
            sign_in_again_requested_at: None,
        };
        let now_ts = Utc::now().timestamp();
        let id_token = key.sign(&json!({
            "iss": "https://idp.example.com",
            "sub": format!("sub-{case}"),
            "aud": "client-1",
            "iat": now_ts,
            "exp": now_ts + 300,
            "nonce": state_payload.nonce,
            "email": oidc_email,
            "email_verified": true,
        }))?;
        idp_oidc.set(
            TOKEN,
            &json!({ "id_token": id_token, "access_token": "tok" }),
        )?;
        let oidc_cookie = build_oidc_state_cookie(
            &app.state.config.token_signing_key,
            OidcScope::StatusPage,
            &oidc_id,
            &state_payload,
            HttpProtocol::Https,
            None,
        )?;
        let req = Request::builder()
            .method(Method::GET)
            .uri(format!(
                "/api/identity/status-page-oidc-callback/{sp_id}/{oidc_id}?code=c1&state={}",
                state_payload.state
            ))
            .header(header::HOST, HOST)
            .header(
                header::COOKIE,
                format!("{}={}", oidc_cookie.name, oidc_cookie.value),
            )
            .header("x-forwarded-for", ip)
            .body(Body::empty())?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} oidc callback");
        assert!(
            app.store
                .find_private_user_by_email(PrivateResourceKind::StatusPage, &sp_id, &oidc_email)
                .await?
                .is_none(),
            "{case} oidc callback must not JIT-provision"
        );

        // 5. Exchange login code (must refuse without spending the code)
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/status-page/exchange-login-code/{sp_id}"))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", ip)
            .body(Body::from(
                json!({ "data": { "loginCode": login_code } }).to_string(),
            ))?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} exchange-login-code");

        // 6. Magic-link send obeys IP allowlist and resource gates.
        let req = Request::builder()
            .method(Method::POST)
            .uri("/status-page/send-magic-link")
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header("x-forwarded-for", ip)
            .body(Body::from(
                json!({ "data": { "statusPageId": sp_id, "email": "existing-sp@example.com" } })
                    .to_string(),
            ))?;
        let (st, _, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} send-magic-link");

        // 7. Refresh token without master-password cookie -> refused + clears session cookies
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/status-page/refresh-token/{sp_id}"))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &refresh_cookie)
            .header("x-forwarded-for", ip)
            .body(Body::from("{}"))?;
        let (st, hdrs, _) = app.send(req).await?;
        assert_eq!(st, expected_status, "{case} refresh without master pw");
        assert!(
            hdrs.get_all(header::SET_COOKIE).iter().count() >= 2,
            "{case} refresh must clear session cookies"
        );

        // 7. Refresh token WITH master-password cookie:
        //    - allowed ONLY when active + IP-allowed + enableMasterPassword (returns 200 `{}`)
        //    - blocked when archived or IP-blocked (even with valid master-password cookie!)
        let combined = format!("{refresh_cookie}; {master_cookie}");
        let req = Request::builder()
            .method(Method::POST)
            .uri(format!("/status-page/refresh-token/{sp_id}"))
            .header(header::HOST, HOST)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::COOKIE, &combined)
            .header("x-forwarded-for", ip)
            .body(Body::from("{}"))?;
        let (st, _, body_bytes) = app.send(req).await?;
        if master_pw {
            assert_eq!(st, StatusCode::OK, "{case} master-pw refresh fallback");
            let parsed: Value = serde_json::from_slice(&body_bytes)?;
            assert_eq!(parsed, json!({}));

            // A legacy master-password cookie without `pwv` must be rejected.
            let combined_legacy = format!("{refresh_cookie}; {legacy_master_cookie}");
            let legacy_req = Request::builder()
                .method(Method::POST)
                .uri(format!("/status-page/refresh-token/{sp_id}"))
                .header(header::HOST, HOST)
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::COOKIE, &combined_legacy)
                .header("x-forwarded-for", ip)
                .body(Body::from("{}"))?;
            let (legacy_st, _, _) = app.send(legacy_req).await?;
            assert_eq!(
                legacy_st, expected_status,
                "{case} legacy master-pw cookie without pwv must be rejected"
            );
        } else {
            assert_eq!(st, expected_status, "{case} refresh with master-pw cookie");
        }
    }

    // Also verify master-password-only refresh (no refresh-token cookie) blocks archived/IP-blocked.
    let mut blocked_mp = base_details.clone();
    blocked_mp.has_master_password = true;
    blocked_mp.config.require_sign_in = false;
    app.store.seed_private_resource_details(blocked_mp.clone());
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/status-page/refresh-token/{sp_id}"))
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &master_cookie)
        .header("x-forwarded-for", "198.51.100.42")
        .body(Body::from("{}"))?;
    let (st, _, _) = app.send(req).await?;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let mut archived_mp = blocked_mp;
    archived_mp.is_archived = true;
    app.store.seed_private_resource_details(archived_mp);
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/status-page/refresh-token/{sp_id}"))
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::COOKIE, &master_cookie)
        .header("x-forwarded-for", "203.0.113.9")
        .body(Body::from("{}"))?;
    let (st, hdrs, _) = app.send(req).await?;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert!(
        hdrs.get_all(header::SET_COOKIE).iter().count() >= 2,
        "archived master-pw refresh must clear session cookies"
    );

    // Restoring active + allowed IP allows the unspent login code to succeed.
    app.store.seed_private_resource_details(base_details);
    let req = Request::builder()
        .method(Method::POST)
        .uri(format!("/status-page/exchange-login-code/{sp_id}"))
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.9")
        .body(Body::from(
            json!({ "data": { "loginCode": login_code } }).to_string(),
        ))?;
    let (st, _, _) = app.send(req).await?;
    assert_eq!(st, StatusCode::OK);
    Ok(())
}

/// `set_webauthn_counter` enforces monotonic counter advancement and returns
/// `false` for missing keys or non-advancing counters (both in-memory and PG).
async fn webauthn_counter_enforces_monotonic_updates() -> TestResult {
    let app = App::new()?;
    let user_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: user_id.clone(),
            email: "counter-check@acme.test".to_string(),
            name: "Counter Check".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: true,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: true,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        })
        .await?;
    let cred_row_id = Uuid::new_v4().to_string();
    app.store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: cred_row_id.clone(),
            user_id: user_id.clone(),
            name: "YubiKey".to_string(),
            credential_id: format!("cred-{}", Uuid::new_v4()),
            public_key_cose_b64: STANDARD.encode(b"dummy-cose"),
            counter: 0,
            transports: vec!["usb".to_string()],
            is_passkey: Some(false),
        })
        .await?;

    // Stateless 0 -> 0 is permitted.
    assert!(app.store.set_webauthn_counter(&cred_row_id, 0).await?);
    // Advancing 0 -> 5 succeeds.
    assert!(app.store.set_webauthn_counter(&cred_row_id, 5).await?);
    // Replay / rollback (5 -> 5, 5 -> 4, 5 -> 0) fails atomically.
    assert!(!app.store.set_webauthn_counter(&cred_row_id, 5).await?);
    assert!(!app.store.set_webauthn_counter(&cred_row_id, 4).await?);
    assert!(!app.store.set_webauthn_counter(&cred_row_id, 0).await?);
    // Advancing 5 -> 6 succeeds.
    assert!(app.store.set_webauthn_counter(&cred_row_id, 6).await?);
    // Missing row returns false.
    assert!(
        !app.store
            .set_webauthn_counter(&Uuid::new_v4().to_string(), 7)
            .await?
    );
    Ok(())
}

/// `POST /api/identity/verify-webauthn-auth` refuses sign-in when
/// `set_webauthn_counter` returns `false` (key deleted or counter did not advance).
#[tokio::test]
async fn verify_webauthn_auth_refuses_when_counter_update_returns_false() -> TestResult {
    let mem = Arc::new(InMemoryIdentityStore::default());
    mem.simulate_webauthn_counter_miss(true);
    let challenges = Arc::new(InMemoryChallengeStore::default());
    let cfg = AuthConfig::new(HOST, HttpProtocol::Https, SECRET);
    let state = Arc::new(IdentityAppState::new(
        cfg,
        mem.clone() as Arc<dyn IdentityStore>,
        challenges.clone(),
        Arc::new(Provider::default()),
    )?);
    let router = build_identity_router(state);

    let password = "WebAuthn-Second-Factor-Pass-9!";
    let salt = PasswordHash::generate_salt();
    let pw_hash = PasswordHash::hash(password, &salt, SECRET)?;
    let user_id = Uuid::new_v4().to_string();
    mem.upsert_user(UserRecord {
        id: user_id.clone(),
        email: "webauthn-2fa@acme.test".to_string(),
        name: "Key Holder".to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: pw_hash,
        password_salt: Some(salt),
        is_password_generated: false,
        is_email_verified: true,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: true,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    })
    .await?;

    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, &rng)?;
    let keypair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_ASN1_SIGNING, pkcs8.as_ref())?;
    let cose = encode_es256_cose_key(keypair.public_key().as_ref());
    let cred_id = URL_SAFE_NO_PAD.encode(b"sec-key-2fa-cred-id");
    mem.save_webauthn_credential(StoredWebAuthnCredential {
        id: Uuid::new_v4().to_string(),
        user_id: user_id.clone(),
        name: "Hardware Key".to_string(),
        credential_id: cred_id.clone(),
        public_key_cose_b64: URL_SAFE_NO_PAD.encode(&cose),
        counter: 1,
        transports: vec!["usb".to_string()],
        is_passkey: Some(false),
    })
    .await?;

    let challenge = URL_SAFE_NO_PAD.encode(b"challenge-verify-webauthn-auth-1");
    challenges
        .set(
            &challenge_keys::security_key_login(&user_id),
            challenge.clone(),
            std::time::Duration::from_secs(300),
        )
        .await?;

    let client_data_json = json!({
        "type": "webauthn.get",
        "challenge": challenge,
        "origin": format!("https://{HOST}"),
    })
    .to_string();
    let mut auth_data = Sha256::digest(HOST.as_bytes()).to_vec();
    auth_data.push(0x01); // UP flag
    auth_data.extend_from_slice(&2u32.to_be_bytes()); // signCount = 2 > 1
    let mut signed = auth_data.clone();
    signed.extend_from_slice(&Sha256::digest(client_data_json.as_bytes()));
    let sig = keypair.sign(&rng, &signed)?;

    let body = json!({
        "data": {
            "email": "webauthn-2fa@acme.test",
            "password": password,
            "credential": {
                "id": cred_id,
                "rawId": cred_id,
                "type": "public-key",
                "response": {
                    "clientDataJSON": URL_SAFE_NO_PAD.encode(client_data_json.as_bytes()),
                    "authenticatorData": URL_SAFE_NO_PAD.encode(&auth_data),
                    "signature": URL_SAFE_NO_PAD.encode(sig.as_ref()),
                }
            }
        }
    });
    let req = Request::builder()
        .method(Method::POST)
        .uri("/api/identity/verify-webauthn-auth")
        .header(header::HOST, HOST)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(body.to_string()))?;
    let resp = router.oneshot(req).await?;
    assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    assert!(
        resp.headers().get(header::SET_COOKIE).is_none(),
        "refused 2FA must not issue session cookies"
    );
    let body_bytes = http_body_util::BodyExt::collect(resp.into_body())
        .await?
        .to_bytes();
    let parsed: Value = serde_json::from_slice(&body_bytes)?;
    assert_eq!(
        parsed["message"],
        json!("Security key not registered for user.")
    );
    Ok(())
}

/// A consent to a project's provider older than a day requires an active
/// accepted `TeamMember` row, and blocked or deleted projects archive
/// StatusPage, Dashboard, and Form private resources (and withhold status-page
/// logo delivery).
async fn project_sso_consent_and_blocked_project_private_resources() -> TestResult {
    let app = App::new()?;
    let project_id = Uuid::new_v4().to_string();
    let team_id = Uuid::new_v4().to_string();
    app.store
        .seed_project(&project_id, vec![team_id.clone()], None);
    let user_id = Uuid::new_v4().to_string();
    app.store
        .upsert_user(UserRecord {
            id: user_id.clone(),
            email: "consent-member@acme.test".to_string(),
            name: "Consent Member".to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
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

    let mut provider = saml_provider(&Uuid::new_v4().to_string(), &Idp::new()?, &[&team_id]);
    provider.owner_id = Some(project_id.clone());
    app.store.seed_saml_provider(provider.clone());
    let provider = ProviderToConfirm::from(&provider).consent;
    let holds = || async {
        let store = &app.store;
        let consent = store.find_project_sso_consent(&project_id, &user_id, &provider);
        Ok::<_, AuthError>(consent.await?.is_some())
    };
    assert!(!holds().await?);
    // For a day, in which its provider's next sign-in adds somebody new to the project.
    app.store
        .give_project_sso_consent(&project_id, &user_id, &provider, false, None)
        .await?;
    assert!(holds().await?);
    app.store
        .add_user_to_project_teams(&project_id, &user_id, &[team_id])
        .await?;
    assert!(holds().await?);

    // On PostgreSQL, also verify soft-deleted / unaccepted TeamMember revokes consent
    // and blocked/deleted projects archive StatusPage, Dashboard, and Form resources.
    if let Some(pg) = app.store.postgres() {
        let pool = pg.pool();
        let proj_uuid = Uuid::parse_str(&project_id)?;
        let user_uuid = Uuid::parse_str(&user_id)?;

        sqlx::query(
            r#"UPDATE "UserProjectSsoConsent" SET "createdAt" = now() - interval '25 hours'"#,
        )
        .execute(pool)
        .await?;
        assert!(holds().await?);
        sqlx::query(
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false
               WHERE "projectId" = $1 AND "userId" = $2"#,
        )
        .bind(proj_uuid)
        .bind(user_uuid)
        .execute(pool)
        .await?;
        assert!(!holds().await?);

        sqlx::query(
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = true, "deletedAt" = now()
               WHERE "projectId" = $1 AND "userId" = $2"#,
        )
        .bind(proj_uuid)
        .bind(user_uuid)
        .execute(pool)
        .await?;
        assert!(!holds().await?);

        let sp_id = Uuid::new_v4().to_string();
        let dash_id = Uuid::new_v4().to_string();
        let form_id = Uuid::new_v4().to_string();
        for (kind, res_id, logo) in [
            (
                PrivateResourceKind::StatusPage,
                &sp_id,
                Some("https://status.example.com/logo.png".to_string()),
            ),
            (PrivateResourceKind::Dashboard, &dash_id, None),
            (PrivateResourceKind::Form, &form_id, None),
        ] {
            app.store
                .seed_private_resource_details(PrivateResourceDetails {
                    config: PrivateResourceConfig {
                        kind,
                        resource_id: res_id.clone(),
                        project_id: project_id.clone(),
                        require_sign_in: true,
                        allow_password_sign_in: true,
                        allow_magic_link_sign_in: false,
                        public_url: format!("https://{HOST}/res/{res_id}"),
                        name: "Res".to_string(),
                    },
                    is_archived: false,
                    has_master_password: false,
                    ip_allowlist: Vec::new(),
                    logo_url: logo,
                    smtp_config_id: None,
                });
        }
        // Flush async seed before querying details.
        for (kind, res_id) in [
            (PrivateResourceKind::StatusPage, &sp_id),
            (PrivateResourceKind::Dashboard, &dash_id),
            (PrivateResourceKind::Form, &form_id),
        ] {
            let active = app
                .store
                .find_private_resource_details(kind, res_id)
                .await?
                .ok_or("active resource")?;
            assert!(!active.is_archived, "{kind:?} should start active");
            if kind == PrivateResourceKind::StatusPage {
                assert!(active.logo_url.is_some(), "active status page serves logo");
            }
        }

        // Blocking the owning project archives all three resources and withholds logo.
        sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
            .bind(proj_uuid)
            .execute(pool)
            .await?;
        for (kind, res_id) in [
            (PrivateResourceKind::StatusPage, &sp_id),
            (PrivateResourceKind::Dashboard, &dash_id),
            (PrivateResourceKind::Form, &form_id),
        ] {
            let blocked = app
                .store
                .find_private_resource_details(kind, res_id)
                .await?
                .ok_or("blocked resource")?;
            assert!(
                blocked.is_archived,
                "{kind:?} must be archived when project is blocked"
            );
            if kind == PrivateResourceKind::StatusPage {
                assert!(
                    blocked.logo_url.is_none(),
                    "blocked project must not serve logo"
                );
            }
        }

        // Unblocking and soft-deleting the owning project also archives all three.
        sqlx::query(
            r#"UPDATE "Project" SET "isBlocked" = false, "deletedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(proj_uuid)
        .execute(pool)
        .await?;
        for (kind, res_id) in [
            (PrivateResourceKind::StatusPage, &sp_id),
            (PrivateResourceKind::Dashboard, &dash_id),
            (PrivateResourceKind::Form, &form_id),
        ] {
            let deleted = app
                .store
                .find_private_resource_details(kind, res_id)
                .await?
                .ok_or("deleted-project resource")?;
            assert!(
                deleted.is_archived,
                "{kind:?} must be archived when project is deleted"
            );
        }
    }
    Ok(())
}

ou_auth::twin_tests!(
    global_sso_refusal_screens_use_custom_invite_message_source,
    dashboard_and_form_sso_start_routes_validate_provider_config,
    status_page_exchange_code_checks_sso_validity_and_ip_allowlist_wording,
    status_page_sso_oidc_exchange_and_refresh_enforce_sign_in_resource_gates,
    webauthn_counter_enforces_monotonic_updates,
    project_sso_consent_and_blocked_project_private_resources,
);
