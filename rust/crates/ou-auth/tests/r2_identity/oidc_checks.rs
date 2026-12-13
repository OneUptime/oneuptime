//! OIDC sign-ins hold an ID token to what Node's OIDC code holds it to: the
//! issuer its provider was configured with, and Google's and Microsoft's
//! own rules for how theirs are signed.

use crate::common::{query_value, App, TestResult, HOST, PROJECT, SECRET, TEAM};
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_FIXED_SIGNING, RSA_PKCS1_SHA256,
};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use bytes::Bytes;
use chrono::Utc;
use http::HeaderMap;
use ou_auth::oidc::{
    GoogleSignInConfig, Jwk, JwkSet, MicrosoftSignInConfig, OidcDiscoveryDocument, OidcHttpFetcher,
    OidcHttpResponse, MICROSOFT_CONSUMER_TENANT_ID,
};
use ou_auth::router::OidcProviderConfig;
use ou_auth::{AuthConfig, AuthError, HttpProtocol};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const DISCOVERY: &str = "https://idp.example.com/.well-known/openid-configuration";
const TOKEN: &str = "https://idp.example.com/token";
const GOOGLE_TOKEN: &str = "https://oauth2.googleapis.com/token";
const GOOGLE_KEYS: &str = "https://www.googleapis.com/oauth2/v3/certs";
const MICROSOFT_TOKEN: &str = "https://login.microsoftonline.com/common/oauth2/v2.0/token";
const MICROSOFT_KEYS: &str = "https://login.microsoftonline.com/common/discovery/v2.0/keys";

/// Answers each URL with what was set for it, as an identity provider would.
#[derive(Debug, Default)]
struct Provider {
    routes: parking_lot::RwLock<HashMap<String, Vec<u8>>>,
}

impl Provider {
    fn set(&self, url: &str, body: &impl serde::Serialize) -> TestResult {
        self.routes
            .write()
            .insert(url.to_string(), serde_json::to_vec(body)?);
        Ok(())
    }
}

#[async_trait::async_trait]
impl OidcHttpFetcher for Provider {
    async fn fetch(
        &self,
        _method: Method,
        url: &str,
        _headers: HeaderMap,
        _body: Option<Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        let body = self.routes.read().get(url).cloned();
        let body = body.ok_or_else(|| AuthError::NotFound(url.to_string()))?;
        Ok(OidcHttpResponse { status: 200, body })
    }
}

/// A compact token of `header` and `claims`, signed by `sign`.
fn token(
    header: &Value,
    claims: &Value,
    sign: impl Fn(&[u8]) -> Fallible<Vec<u8>>,
) -> Fallible<String> {
    let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(header)?);
    let claims = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
    let input = format!("{header}.{claims}");
    let signature = sign(input.as_bytes())?;
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// An OIDC provider whose keys sign with ES256, as the one at `DISCOVERY`.
struct Es256 {
    key: EcdsaKeyPair,
}

impl Es256 {
    fn new(provider: &Provider) -> Fallible<Self> {
        let pkcs8 =
            EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())?;
        let key = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())?;
        let point = key.public_key().as_ref();
        let encode = |bytes: &[u8]| Some(URL_SAFE_NO_PAD.encode(bytes));
        let jwk = Jwk {
            kty: "EC".to_string(),
            kid: Some("k1".to_string()),
            key_use: Some("sig".to_string()),
            alg: Some("ES256".to_string()),
            n: None,
            e: None,
            crv: Some("P-256".to_string()),
            x: encode(point.get(1..33).ok_or("point")?),
            y: encode(point.get(33..65).ok_or("point")?),
        };
        provider.set(
            DISCOVERY,
            &OidcDiscoveryDocument {
                issuer: "https://idp.example.com".to_string(),
                authorization_endpoint: "https://idp.example.com/authorize".to_string(),
                token_endpoint: TOKEN.to_string(),
                jwks_uri: "https://idp.example.com/jwks".to_string(),
                userinfo_endpoint: None,
                id_token_signing_alg_values_supported: Some(vec!["ES256".to_string()]),
            },
        )?;
        provider.set("https://idp.example.com/jwks", &JwkSet { keys: vec![jwk] })?;
        Ok(Self { key })
    }

    fn sign(&self, claims: &Value) -> Fallible<String> {
        let header = json!({"alg": "ES256", "typ": "JWT", "kid": "k1"});
        token(&header, claims, |input| {
            let signature = self.key.sign(&SystemRandom::new(), input)?;
            Ok(signature.as_ref().to_vec())
        })
    }
}

/// Google's or Microsoft's signing key `kid`.
struct Rs256 {
    key: RsaKeyPair,
    kid: &'static str,
}

impl Rs256 {
    fn new(kid: &'static str) -> Fallible<Self> {
        let key = RsaKeyPair::generate(KeySize::Rsa2048)?;
        Ok(Self { key, kid })
    }

    fn jwks(&self) -> JwkSet {
        let public = self.key.public_key();
        let encode = |bytes: &[u8]| Some(URL_SAFE_NO_PAD.encode(bytes));
        JwkSet {
            keys: vec![Jwk {
                kty: "RSA".to_string(),
                kid: Some(self.kid.to_string()),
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

    /// A token of `claims` this key signs, its header naming `kid`.
    fn sign_as(&self, kid: &str, claims: &Value) -> Fallible<String> {
        let header = json!({"alg": "RS256", "typ": "JWT", "kid": kid});
        token(&header, claims, |input| {
            let mut signature = vec![0; self.key.public_modulus_len()];
            self.key.sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                input,
                &mut signature,
            )?;
            Ok(signature)
        })
    }
}

/// A sign-in under way: its state cookie, and what its redirect asked the
/// provider to send back.
struct Started {
    cookie: String,
    state: String,
    nonce: String,
}

async fn start(app: &App, uri: &str) -> Fallible<Started> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(uri)
        .body(Body::empty())?;
    let (status, headers, _) = app.send(request).await?;
    assert_eq!(status, StatusCode::SEE_OTHER, "{uri}");
    let cookie = headers
        .get_all(header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split(';').next())
        .collect::<Vec<_>>()
        .join("; ");
    let location = headers
        .get(header::LOCATION)
        .and_then(|value| value.to_str().ok())
        .ok_or("no redirect")?;
    Ok(Started {
        cookie,
        state: query_value(location, "state")?,
        nonce: query_value(location, "nonce")?,
    })
}

/// The provider's redirect back to `callback`, and the refusal it got, if
/// any.
async fn finish(app: &App, callback: &str, started: &Started) -> Fallible<(StatusCode, String)> {
    let request = Request::builder()
        .method(Method::GET)
        .uri(format!("{callback}?code=code-1&state={}", started.state))
        .header(header::COOKIE, &started.cookie)
        .body(Body::empty())?;
    let (status, _, body) = app.send(request).await?;
    let refusal = serde_json::from_slice::<Value>(&body)
        .ok()
        .and_then(|answer| answer["message"].as_str().map(str::to_string))
        .unwrap_or_default();
    Ok((status, refusal))
}

/// A project OIDC provider at `DISCOVERY`, as its administrator set it up.
fn project_provider(issuer_url: &str) -> OidcProviderConfig {
    OidcProviderConfig {
        id: Uuid::new_v4().to_string(),
        owner_id: Some(PROJECT.to_string()),
        name: "Project OIDC".to_string(),
        description: String::new(),
        is_enabled: true,
        discovery_url: DISCOVERY.to_string(),
        issuer_url: issuer_url.to_string(),
        authorization_endpoint: "https://idp.example.com/authorize".to_string(),
        client_id: "client-1".to_string(),
        client_secret: "client-secret".to_string(),
        scopes: "openid email".to_string(),
        email_claim: "email".to_string(),
        default_team_ids: vec![TEAM.to_string()],
        disable_sign_up_with_sso: false,
        global_attachments: vec![],
    }
}

/// Signs in through `provider` with an ID token the provider signed.
async fn project_sign_in(
    app: &App,
    idp: &Provider,
    es256: &Es256,
    provider: &OidcProviderConfig,
) -> Fallible<(StatusCode, String)> {
    let id = &provider.id;
    let started = start(app, &format!("/api/identity/oidc/{PROJECT}/{id}")).await?;
    let now = Utc::now().timestamp();
    let id_token = es256.sign(&json!({
        "iss": "https://idp.example.com",
        "sub": "ada-1",
        "aud": "client-1",
        "exp": now + 300,
        "iat": now,
        "nonce": started.nonce,
        "email": "ada@example.com",
        "email_verified": true,
    }))?;
    idp.set(
        TOKEN,
        &json!({ "id_token": id_token, "access_token": "at-1" }),
    )?;
    let callback = format!("/api/identity/oidc-callback/{PROJECT}/{id}");
    finish(app, &callback, &started).await
}

/// OIDC.ts: the token names the issuer the provider's administrator
/// configured, exactly as written, on top of its discovery document's.
async fn a_token_names_the_issuer_its_provider_was_configured_with() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = App::with_fetcher(
        AuthConfig::new(HOST, HttpProtocol::Https, SECRET),
        idp.clone(),
    )?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    for issuer_url in ["https://idp.example.com/", "https://IDP.example.com"] {
        let provider = project_provider(issuer_url);
        app.store.seed_oidc_provider(provider.clone());
        let words =
            format!("OIDC issuer mismatch. Expected {issuer_url} but got https://idp.example.com");
        let answer = project_sign_in(&app, &idp, &es256, &provider).await?;
        assert_eq!(answer, (StatusCode::BAD_REQUEST, words));
    }
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    let (status, _) = project_sign_in(&app, &idp, &es256, &provider).await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    Ok(())
}

/// OIDC.ts: a provider without its discovery address, issuer, client ID
/// or secret signs nobody in.
async fn a_provider_set_up_only_in_part_signs_nobody_in() -> TestResult {
    let idp = Arc::new(Provider::default());
    let es256 = Es256::new(&idp)?;
    let app = App::with_fetcher(
        AuthConfig::new(HOST, HttpProtocol::Https, SECRET),
        idp.clone(),
    )?;
    app.store
        .seed_project(PROJECT, vec![TEAM.to_string()], None);
    let parts: [fn(&mut OidcProviderConfig) -> &mut String; 4] = [
        |provider| &mut provider.discovery_url,
        |provider| &mut provider.issuer_url,
        |provider| &mut provider.client_id,
        |provider| &mut provider.client_secret,
    ];
    for part in parts {
        let provider = project_provider("https://idp.example.com");
        app.store.seed_oidc_provider(provider.clone());
        let id = &provider.id;
        let started = start(&app, &format!("/api/identity/oidc/{PROJECT}/{id}")).await?;
        let mut incomplete = provider.clone();
        part(&mut incomplete).clear();
        app.store.seed_oidc_provider(incomplete);
        let callback = format!("/api/identity/oidc-callback/{PROJECT}/{id}");
        let answer = finish(&app, &callback, &started).await?;
        let words = "OIDC Config is incomplete".to_string();
        assert_eq!(answer, (StatusCode::BAD_REQUEST, words));
    }
    let provider = project_provider("https://idp.example.com");
    app.store.seed_oidc_provider(provider.clone());
    let (status, _) = project_sign_in(&app, &idp, &es256, &provider).await?;
    assert_eq!(status, StatusCode::SEE_OTHER);
    Ok(())
}

/// RemoteJwtVerifier: Continue with Google and Sign in with Microsoft take
/// only a token signed with RS256 by the key it names.
async fn google_and_microsoft_take_rs256_tokens_by_the_key_they_name() -> TestResult {
    let idp = Arc::new(Provider::default());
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
    let app = App::with_fetcher(config, idp.clone())?;
    let es256 = Es256::new(&idp)?;
    let google = Rs256::new("g1")?;
    let microsoft = Rs256::new("m1")?;
    idp.set(GOOGLE_KEYS, &google.jwks())?;
    idp.set(MICROSOFT_KEYS, &microsoft.jwks())?;
    let now = Utc::now().timestamp();
    let google_claims = |nonce: &str| {
        json!({
            "iss": "https://accounts.google.com",
            "aud": "google-client",
            "sub": "g-ada",
            "nonce": nonce,
            "email": "ada@gmail.com",
            "email_verified": true,
            "exp": now + 300,
        })
    };
    let microsoft_claims = |nonce: &str| {
        json!({
            "tid": MICROSOFT_CONSUMER_TENANT_ID,
            "iss": format!("https://login.microsoftonline.com/{MICROSOFT_CONSUMER_TENANT_ID}/v2.0"),
            "aud": "microsoft-client",
            "oid": "m-ada",
            "nonce": nonce,
            "email": "ada@outlook.com",
            "exp": now + 300,
        })
    };
    type Sign<'a> = Box<dyn Fn(&str) -> Fallible<String> + 'a>;
    let cases: Vec<(&str, &str, Sign<'_>, Option<&str>)> = vec![
        (
            "google",
            GOOGLE_TOKEN,
            Box::new(|nonce| es256.sign(&google_claims(nonce))),
            Some("The Google ID token is not valid: The token is not signed with RS256."),
        ),
        (
            "google",
            GOOGLE_TOKEN,
            Box::new(|nonce| google.sign_as("", &google_claims(nonce))),
            Some("The Google ID token is not valid: The token does not name its key."),
        ),
        (
            "google",
            GOOGLE_TOKEN,
            Box::new(|nonce| microsoft.sign_as("m1", &google_claims(nonce))),
            Some("The Google ID token is not valid: The token is signed with an unknown key."),
        ),
        (
            "google",
            GOOGLE_TOKEN,
            Box::new(|nonce| google.sign_as("g1", &google_claims(nonce))),
            None,
        ),
        (
            "microsoft",
            MICROSOFT_TOKEN,
            Box::new(|nonce| google.sign_as("g1", &microsoft_claims(nonce))),
            Some("The Microsoft ID token is not valid: The token is signed with an unknown key."),
        ),
        (
            "microsoft",
            MICROSOFT_TOKEN,
            Box::new(|nonce| microsoft.sign_as("m1", &microsoft_claims(nonce))),
            None,
        ),
    ];
    for (name, token_url, sign, refusal) in cases {
        let started = start(&app, &format!("/api/identity/{name}/sign-in")).await?;
        idp.set(token_url, &json!({ "id_token": sign(&started.nonce)? }))?;
        let callback = format!("/api/identity/{name}/callback");
        let (status, words) = finish(&app, &callback, &started).await?;
        match refusal {
            Some(refusal) => {
                assert_eq!((status, words.as_str()), (StatusCode::BAD_REQUEST, refusal))
            }
            None => assert_eq!(status, StatusCode::SEE_OTHER, "{name}: {words}"),
        }
    }
    Ok(())
}

ou_auth::twin_tests!(
    a_token_names_the_issuer_its_provider_was_configured_with,
    a_provider_set_up_only_in_part_signs_nobody_in,
    google_and_microsoft_take_rs256_tokens_by_the_key_they_name,
);
