//! OIDC ID tokens held to what openid-client v5 (behind `OIDC.ts`) checks.

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, TimeZone, Utc};
use ou_auth::oidc::{verify_asymmetric_id_token, IdTokenValidation, Jwk, JwkSet};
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
