//! A Google Cloud service account's key, and the token it is exchanged for: what the Google
//! Workspace and Google SecOps connectors sign in with
//! (<https://developers.google.com/identity/protocols/oauth2/service-account>).

use crate::transport::HttpRequest;
use crate::ConnectorError;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::Method;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::PrivateKeyDer;
use serde_json::{json, Value};
use std::fmt;
use std::time::Duration;
use url::Url;

/// Google gives a token for an hour at most.
const LIFETIME_SECONDS: i64 = 3600;
/// Signed this far in the past, so a clock that is fast here is not "not valid yet" there.
const CLOCK_SKEW_SECONDS: i64 = 60;
const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";

/// A service account's key.
pub(crate) struct ServiceAccount {
    /// The account, which is no secret.
    pub email: String,
    key: RsaKeyPair,
    /// The key as it was pasted, to take out of what is said.
    pub private_key: String,
    /// Where its assertions are exchanged: always one of Google's.
    pub token_uri: String,
}

impl fmt::Debug for ServiceAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceAccount")
            .field("email", &self.email)
            .finish_non_exhaustive()
    }
}

fn refused(why: &str) -> ConnectorError {
    ConnectorError::new(format!("Service account JSON {why}"))
}

/// Whether an assertion may be sent to `uri`: it is as good as the key for an hour, and a key's
/// file could name anyone.
fn is_of_google(uri: &Url) -> bool {
    let host = uri.host_str().unwrap_or("");
    uri.scheme() == "https"
        && uri.username().is_empty()
        && (host == "accounts.google.com" || host.ends_with(".googleapis.com"))
}

impl ServiceAccount {
    /// The key in `json`, as Google Cloud gives it.
    ///
    /// # Errors
    ///
    /// What the pasted file is missing, for the person who pasted it.
    pub fn read(json: &str) -> Result<Self, ConnectorError> {
        let file: Value = serde_json::from_str(json).map_err(|_| refused("is not valid JSON."))?;
        let Value::Object(file) = file else {
            return Err(refused("must be a JSON object."));
        };
        let text = |key: &str| file.get(key).and_then(Value::as_str);
        let (Some(email), Some(private_key)) = (text("client_email"), text("private_key")) else {
            return Err(refused(
                "must contain client_email and private_key as strings.",
            ));
        };
        if email.is_empty() || private_key.is_empty() {
            return Err(refused("must contain client_email and private_key."));
        }
        let token_uri = text("token_uri")
            .filter(|uri| !uri.is_empty())
            .unwrap_or(TOKEN_URI);
        let uri = Url::parse(token_uri)
            .map_err(|_| refused("token_uri must be an absolute https URL."))?;
        if !is_of_google(&uri) {
            return Err(refused("token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."));
        }
        let key = rsa_key(private_key).ok_or_else(|| refused("private_key is not a readable PEM private key. Check that newlines are real newlines and the key is not encrypted."))?;
        Ok(Self {
            email: email.to_owned(),
            key,
            private_key: private_key.to_owned(),
            token_uri: uri.into(),
        })
    }

    /// The assertion that asks for `scope`, acting as `subject` when one is named, and the
    /// request that exchanges it for a token.
    ///
    /// # Errors
    ///
    /// When the key cannot sign.
    pub fn exchange(
        &self,
        scope: &str,
        subject: Option<&str>,
        now: DateTime<Utc>,
        timeout: Duration,
    ) -> Result<(String, HttpRequest), ConnectorError> {
        let issued = now.timestamp() - CLOCK_SKEW_SECONDS;
        let mut claims = json!({
            "iss": self.email,
            "scope": scope,
            "aud": self.token_uri,
            "iat": issued,
            "exp": issued + LIFETIME_SECONDS,
        });
        if let Some(subject) = subject {
            claims["sub"] = subject.into();
        }
        let encoded = |value: &Value| URL_SAFE_NO_PAD.encode(value.to_string());
        let signed = format!(
            "{}.{}",
            encoded(&json!({ "alg": "RS256", "typ": "JWT" })),
            encoded(&claims)
        );
        let mut signature = vec![0; self.key.public_modulus_len()];
        self.key
            .sign(
                &RSA_PKCS1_SHA256,
                &SystemRandom::new(),
                signed.as_bytes(),
                &mut signature,
            )
            .map_err(|_| refused("private_key could not sign the sign-in."))?;
        let assertion = format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature));
        let request = HttpRequest::new(Method::POST, &self.token_uri, timeout)
            .header("Accept", "application/json")
            .form(&[
                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                ("assertion", &assertion),
            ]);
        Ok((assertion, request))
    }
}

fn rsa_key(pem: &str) -> Option<RsaKeyPair> {
    match PrivateKeyDer::from_pem_slice(pem.as_bytes()).ok()? {
        PrivateKeyDer::Pkcs8(der) => RsaKeyPair::from_pkcs8(der.secret_pkcs8_der()).ok(),
        PrivateKeyDer::Pkcs1(der) => RsaKeyPair::from_der(der.secret_pkcs1_der()).ok(),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
    use aws_lc_rs::rsa::KeySize;
    use aws_lc_rs::signature::{KeyPair as _, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256};
    use base64::engine::general_purpose::STANDARD;

    /// A key made for a test, as PEM, with its pair.
    fn made_key() -> Option<(RsaKeyPair, String)> {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048).ok()?;
        let der: Pkcs8V1Der<'_> = pair.as_der().ok()?;
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            STANDARD.encode(der.as_ref())
        );
        Some((pair, pem))
    }

    #[test]
    fn an_assertion_is_signed_by_the_key_and_names_who_it_acts_as() -> Result<(), String> {
        let (pair, pem) = made_key().ok_or("no RSA key could be made for the test")?;
        let file =
            json!({ "client_email": "reader@acme.iam.gserviceaccount.com", "private_key": pem });
        let account = ServiceAccount::read(&file.to_string());
        let now = DateTime::from_timestamp(1_789_207_200, 0).unwrap_or_default();
        let exchanged = account.and_then(|account| {
            account.exchange(
                "scope",
                Some("admin@acme.example"),
                now,
                Duration::from_secs(5),
            )
        });
        let assertion = exchanged
            .map(|(assertion, _)| assertion)
            .unwrap_or_default();
        let parts: Vec<&str> = assertion.split('.').collect();
        let [header, claims, signature] = parts.as_slice() else {
            return Err(format!("not a signed JWT: {assertion:?}"));
        };
        let decoded = |part: &str| {
            let bytes = URL_SAFE_NO_PAD.decode(part).unwrap_or_default();
            serde_json::from_slice::<Value>(&bytes).unwrap_or_default()
        };
        assert_eq!(decoded(header), json!({ "alg": "RS256", "typ": "JWT" }));
        assert_eq!(
            decoded(claims),
            json!({
                "iss": "reader@acme.iam.gserviceaccount.com", "sub": "admin@acme.example",
                "scope": "scope", "aud": TOKEN_URI,
                "iat": 1_789_207_140, "exp": 1_789_210_740
            })
        );
        let signature = URL_SAFE_NO_PAD.decode(signature).unwrap_or_default();
        let verified =
            UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, pair.public_key().as_ref())
                .verify(format!("{header}.{claims}").as_bytes(), &signature);
        assert!(verified.is_ok());
        Ok(())
    }

    #[test]
    fn a_pasted_key_says_what_it_is_missing_and_never_goes_anywhere_but_google() {
        let pem = made_key().map(|(_, pem)| pem).unwrap_or_default();
        let with = |uri: &str| {
            json!({ "client_email": "a@b", "private_key": pem, "token_uri": uri }).to_string()
        };
        for (json, why) in [
            ("{".to_owned(), "Service account JSON is not valid JSON."),
            ("[]".to_owned(), "Service account JSON must be a JSON object."),
            (json!({ "client_email": {}, "private_key": "x" }).to_string(), "Service account JSON must contain client_email and private_key as strings."),
            (json!({ "client_email": "", "private_key": "x" }).to_string(), "Service account JSON must contain client_email and private_key."),
            (json!({ "client_email": "a@b", "private_key": "x" }).to_string(), "Service account JSON private_key is not a readable PEM private key. Check that newlines are real newlines and the key is not encrypted."),
            (with("token"), "Service account JSON token_uri must be an absolute https URL."),
            (with("http://oauth2.googleapis.com/token"), "Service account JSON token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."),
            (with("https://googleapis.com.evil.example/token"), "Service account JSON token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."),
            (with("https://evil.example/?.googleapis.com"), "Service account JSON token_uri must be an https URL on a Google host such as https://oauth2.googleapis.com/token."),
        ] {
            let said = ServiceAccount::read(&json).err().map(|error| error.to_string());
            assert_eq!(said.as_deref(), Some(why));
        }
        assert!(ServiceAccount::read(&with("https://oauth2.googleapis.com/token")).is_ok());
    }
}
