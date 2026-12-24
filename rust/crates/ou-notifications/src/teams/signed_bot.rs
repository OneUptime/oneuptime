//! A Bot Framework of a test's own: it signs what Microsoft Teams delivers to the bot, and serves
//! the keys the server checks that with.

use std::error::Error;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{KeyPair as _, RsaKeyPair, RSA_PKCS1_SHA256};
use axum::body::Body;
use axum::http::Request;
use axum::routing::get;
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::Utc;
use serde_json::{json, Value};
use tokio::net::TcpListener;

use super::{BotFrameworkTokenVerifier, MicrosoftTeamsCloud};

/// The app the bot is.
pub const BOT_APP_ID: &str = "00000000-0000-0000-0000-0000000c4a75";

const KEY_ID: &str = "the-key";

type SignedBotError = Box<dyn Error + Send + Sync>;

/// Signs as the Bot Framework does.
#[derive(Debug)]
pub struct SignedBot {
    key_pair: RsaKeyPair,
    /// Where its keys are looked up.
    metadata_url: String,
}

impl SignedBot {
    /// Serves its keys on this machine, as long as the test runs.
    pub async fn start() -> Result<Self, SignedBotError> {
        let key_pair = RsaKeyPair::generate(KeySize::Rsa2048)?;
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let address = format!("http://{}", listener.local_addr()?);
        let public_key = key_pair.public_key();
        let keys = json!({ "keys": [{
            "kid": KEY_ID,
            "kty": "RSA",
            "n": URL_SAFE_NO_PAD.encode(public_key.modulus().big_endian_without_leading_zero()),
            "e": URL_SAFE_NO_PAD.encode(public_key.exponent().big_endian_without_leading_zero()),
            "endorsements": ["msteams"],
        }] });
        let metadata = json!({ "jwks_uri": format!("{address}/keys") });
        let app = Router::new()
            .route("/openid", get(move || async move { Json(metadata) }))
            .route("/keys", get(move || async move { Json(keys) }));
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            key_pair,
            metadata_url: format!("{address}/openid"),
        })
    }

    /// What the server checks its signatures with.
    pub fn verifier(&self) -> BotFrameworkTokenVerifier {
        BotFrameworkTokenVerifier::new(
            MicrosoftTeamsCloud::Commercial,
            BOT_APP_ID,
            Some(self.metadata_url.clone()),
        )
    }

    /// The request `activity` is delivered to the bot with.
    pub fn delivery(&self, activity: &Value) -> Result<Request<Body>, SignedBotError> {
        let request = Request::post("/api/microsoft-bot/messages")
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {}", self.token()?))
            .body(Body::from(activity.to_string()))?;
        Ok(request)
    }

    fn token(&self) -> Result<String, SignedBotError> {
        let now = Utc::now().timestamp();
        let header = json!({ "alg": "RS256", "kid": KEY_ID, "typ": "JWT" });
        let claims = json!({
            "iss": "https://api.botframework.com",
            "aud": BOT_APP_ID,
            "nbf": now - 60,
            "exp": now + 600,
            "serviceurl": "https://smba.trafficmanager.net/teams/",
        });
        let [header, claims] =
            [header, claims].map(|part| URL_SAFE_NO_PAD.encode(part.to_string()));
        let signed = format!("{header}.{claims}");
        let mut signature = vec![0; self.key_pair.public_modulus_len()];
        self.key_pair.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signed.as_bytes(),
            &mut signature,
        )?;
        Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
    }
}
