//! A service account of the tests' own, and what Google's token endpoint reads of its sign-in.

use aws_lc_rs::encoding::{AsDer as _, Pkcs8V1Der};
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    KeyPair as _, RsaKeyPair, UnparsedPublicKey, RSA_PKCS1_2048_8192_SHA256,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_security_connectors::testing::field_of;
use ou_security_connectors::HttpRequest;
use serde_json::{json, Value};

pub const TOKEN_URI: &str = "https://oauth2.googleapis.com/token";
pub const ACCOUNT: &str = "reader@example-project.iam.gserviceaccount.com";

pub struct ServiceAccount {
    pair: RsaKeyPair,
    /// The key file a person pastes.
    pub json: String,
    /// The key in it.
    pub private_key: String,
}

impl ServiceAccount {
    pub fn new() -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        let pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let der: Pkcs8V1Der<'_> = pair.as_der()?;
        let body = STANDARD.encode(der.as_ref());
        let private_key =
            format!("-----BEGIN PRIVATE KEY-----\n{body}\n-----END PRIVATE KEY-----\n");
        let json = json!({
            "type": "service_account", "private_key": private_key,
            "client_email": ACCOUNT, "token_uri": TOKEN_URI
        });
        Ok(Self {
            pair,
            json: json.to_string(),
            private_key,
        })
    }

    /// What a sign-in claims, when this account signed it.
    pub fn claims(&self, request: &HttpRequest) -> Option<Value> {
        let assertion = field_of(request, "assertion")?;
        let (signed, signature) = assertion.rsplit_once('.')?;
        let signature = URL_SAFE_NO_PAD.decode(signature).ok()?;
        UnparsedPublicKey::new(&RSA_PKCS1_2048_8192_SHA256, self.pair.public_key().as_ref())
            .verify(signed.as_bytes(), &signature)
            .ok()?;
        let claims = URL_SAFE_NO_PAD.decode(signed.split_once('.')?.1).ok()?;
        serde_json::from_slice(&claims).ok()
    }
}
