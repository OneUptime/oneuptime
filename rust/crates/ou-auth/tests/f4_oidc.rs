//! OIDC ID tokens held to what openid-client v5 (behind `OIDC.ts`) checks.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use ou_auth::oidc::{
    complete_oidc_code_exchange, verify_asymmetric_id_token, IdTokenValidation, Jwk, JwkSet,
    OidcCallbackOutcome, OidcHttpFetcher, OidcHttpResponse,
};
use ou_auth::AuthError;
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ISSUER: &str = "https://idp.example.com";
const CLIENT_ID: &str = "client-1";
const NONCE: &str = "nonce-1";

struct Signer {
    kp: EcdsaKeyPair,
    jwks: JwkSet,
    now: DateTime<Utc>,
}

fn signer() -> Result<Signer, Box<dyn std::error::Error>> {
    let rng = SystemRandom::new();
    let pkcs8 = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &rng)?;
    let kp = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8.as_ref())?;
    let raw = kp.public_key().as_ref().to_vec();
    let jwks = JwkSet {
        keys: vec![Jwk {
            kty: "EC".to_string(),
            kid: Some("k1".to_string()),
            key_use: Some("sig".to_string()),
            alg: Some("ES256".to_string()),
            n: None,
            e: None,
            crv: Some("P-256".to_string()),
            x: Some(URL_SAFE_NO_PAD.encode(&raw[1..33])),
            y: Some(URL_SAFE_NO_PAD.encode(&raw[33..65])),
        }],
    };
    let now = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .ok_or("now")?;
    Ok(Signer { kp, jwks, now })
}

impl Signer {
    fn token(&self, claims: &Value) -> Result<String, Box<dyn std::error::Error>> {
        let header = URL_SAFE_NO_PAD.encode(serde_json::to_vec(
            &json!({"alg": "ES256", "typ": "JWT", "kid": "k1"}),
        )?);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?);
        let input = format!("{header}.{payload}");
        let signature = self
            .kp
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| "sign")?;
        Ok(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(signature.as_ref())
        ))
    }

    /// Claims of a token openid-client takes, with `changes` applied (`null` removes one).
    fn claims(&self, changes: &Value) -> Value {
        let ts = self.now.timestamp();
        let mut claims = json!({
            "iss": ISSUER,
            "sub": "user-1",
            "aud": CLIENT_ID,
            "exp": ts + 300,
            "iat": ts,
            "nonce": NONCE,
            "email": "ada@example.com",
        });
        if let (Some(map), Some(changes)) = (claims.as_object_mut(), changes.as_object()) {
            for (key, value) in changes {
                if value.is_null() {
                    map.remove(key);
                } else {
                    map.insert(key.clone(), value.clone());
                }
            }
        }
        claims
    }

    fn verify(
        &self,
        changes: &Value,
    ) -> Result<Result<Map<String, Value>, String>, Box<dyn std::error::Error>> {
        let algs = vec!["ES256".to_string()];
        let token = self.token(&self.claims(changes))?;
        Ok(verify_asymmetric_id_token(
            &token,
            &self.jwks,
            &IdTokenValidation {
                allowed_algs: &algs,
                expected_issuers: &[ISSUER],
                expected_audience: CLIENT_ID,
                expected_nonce: Some(NONCE),
                clock_tolerance_seconds: 60,
                now: Some(self.now),
            },
        )
        .map_err(|err| err.to_string()))
    }
}

#[test]
fn a_token_openid_client_takes_is_taken() -> TestResult {
    let s = signer()?;
    let claims = s.verify(&json!({}))??;
    assert_eq!(claims["sub"], "user-1");
    Ok(())
}

/// openid-client validateJWT and jsonwebtoken: exp, and nbf when there is
/// one, are JSON numbers - a fraction is one; a string is refused rather
/// than read as no limit.
#[test]
fn id_token_times_are_json_numbers() -> TestResult {
    let s = signer()?;
    let ts = s.now.timestamp();
    for removed in ["iss", "aud", "exp"] {
        let mut changes = Map::new();
        changes.insert(removed.to_string(), Value::Null);
        assert!(
            s.verify(&Value::Object(changes))?.is_err(),
            "a token without {removed} is refused"
        );
    }
    for changes in [
        json!({"exp": (ts + 300).to_string()}),
        json!({"nbf": (ts + 3600).to_string()}),
        json!({"nbf": true}),
        json!({"exp": ts as f64 - 60.5}),
        json!({"nbf": ts as f64 + 60.5}),
    ] {
        assert!(s.verify(&changes)?.is_err(), "{changes} is refused");
    }
    for changes in [
        json!({"exp": ts as f64 + 0.5 - 60.0 + 1.0}),
        json!({"nbf": ts as f64 + 59.5}),
    ] {
        assert!(s.verify(&changes)?.is_ok(), "{changes} is taken");
    }
    Ok(())
}

/// Serves fixed responses by URL, as an identity provider would.
#[derive(Debug, Default)]
struct Provider {
    routes: parking_lot::RwLock<std::collections::HashMap<String, OidcHttpResponse>>,
}

impl Provider {
    fn set(&self, url: &str, body: &Value) -> Result<(), Box<dyn std::error::Error>> {
        self.routes.write().insert(
            url.to_string(),
            OidcHttpResponse {
                status: 200,
                body: serde_json::to_vec(body)?,
            },
        );
        Ok(())
    }
}

#[async_trait::async_trait]
impl OidcHttpFetcher for Provider {
    async fn fetch(
        &self,
        _method: http::Method,
        url: &str,
        _headers: http::HeaderMap,
        _body: Option<bytes::Bytes>,
    ) -> Result<OidcHttpResponse, AuthError> {
        self.routes
            .read()
            .get(url)
            .cloned()
            .ok_or_else(|| AuthError::NotFound(url.to_string()))
    }
}

const DISCOVERY: &str = "https://idp.example.com/.well-known/openid-configuration";
const USERINFO: &str = "https://idp.example.com/userinfo";

impl Signer {
    /// A provider whose token endpoint answers with an ID token of these claims.
    fn provider(
        &self,
        claims: &Value,
        userinfo: Option<&Value>,
    ) -> Result<Provider, Box<dyn std::error::Error>> {
        let provider = Provider::default();
        provider.set(
            DISCOVERY,
            &json!({
                "issuer": ISSUER,
                "authorization_endpoint": "https://idp.example.com/authorize",
                "token_endpoint": "https://idp.example.com/token",
                "jwks_uri": "https://idp.example.com/jwks",
                "userinfo_endpoint": USERINFO,
                "id_token_signing_alg_values_supported": ["ES256"],
            }),
        )?;
        provider.set(
            "https://idp.example.com/token",
            &json!({"id_token": self.token(claims)?, "access_token": "at-1"}),
        )?;
        provider.set(
            "https://idp.example.com/jwks",
            &serde_json::to_value(&self.jwks)?,
        )?;
        if let Some(userinfo) = userinfo {
            provider.set(USERINFO, userinfo)?;
        }
        Ok(provider)
    }

    async fn sign_in(&self, provider: &Provider) -> Result<OidcCallbackOutcome, AuthError> {
        complete_oidc_code_exchange(
            provider,
            DISCOVERY,
            CLIENT_ID,
            "secret",
            "https://oneuptime.example.com/identity/oidc-callback",
            "code-1",
            "verifier-1",
            NONCE,
            "email",
            Some(self.now),
        )
        .await
    }
}

/// openid-client validateJWT: an ID token names its subject, and an azp,
/// whenever there is one, names this client (OpenID Connect Core 3.1.3.7,
/// step 5), whatever the audience - a token issued to another party is not
/// this client's sign-in.
#[tokio::test]
async fn an_id_token_names_its_subject_and_this_client_as_its_party() -> TestResult {
    let s = signer()?;
    for changes in [
        json!({"sub": null}),
        json!({"azp": "client-2"}),
        json!({"aud": [CLIENT_ID], "azp": "client-2"}),
        json!({"aud": [CLIENT_ID, "client-2"], "azp": "client-2"}),
        json!({"aud": [CLIENT_ID, "client-2"]}),
        json!({"azp": 7}),
    ] {
        let provider = s.provider(&s.claims(&changes), None)?;
        assert!(s.sign_in(&provider).await.is_err(), "{changes} is refused");
    }
    for changes in [
        json!({}),
        json!({"sub": 7}),
        json!({"azp": CLIENT_ID}),
        json!({"aud": [CLIENT_ID], "azp": CLIENT_ID}),
        json!({"aud": ["client-2", CLIENT_ID], "azp": CLIENT_ID}),
    ] {
        let provider = s.provider(&s.claims(&changes), None)?;
        let outcome = s.sign_in(&provider).await?;
        assert_eq!(outcome.email, "ada@example.com", "{changes} is taken");
    }
    Ok(())
}
