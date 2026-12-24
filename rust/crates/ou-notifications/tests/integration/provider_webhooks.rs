//! The webhooks of the providers of calls and SMS as those post them, signed as each signs its
//! own. Shared by the tests of who may report a call, and what became of a message.

use std::collections::BTreeMap;

use aws_lc_rs::hmac;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request};
use axum::Router;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_notifications::voice_sms::{compute_twilio_signature, sign_sip_voice_gateway_payload};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::router_support::{send, BoxError, Reply};

/// The address the app is known by, which the providers sign for.
pub const PUBLIC_BASE: &str = "https://oneuptime.example.com";

/// The key pair that stands for `secret` where a provider signs with one (Telnyx).
fn telnyx_key(secret: &str) -> Result<Ed25519KeyPair, BoxError> {
    Ok(Ed25519KeyPair::from_seed_unchecked(&Sha256::digest(
        secret,
    ))?)
}

pub fn telnyx_public_key(secret: &str) -> Result<String, BoxError> {
    Ok(STANDARD.encode(telnyx_key(secret)?.public_key().as_ref()))
}

fn hmac_sha256(secret: &str, input: &str) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::sign(&key, input.as_bytes()).as_ref().to_vec()
}

/// Vonage's `Authorization` for these claims.
pub fn vonage_authorization(claims: &Value, secret: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let signature = URL_SAFE_NO_PAD.encode(hmac_sha256(secret, &input));
    format!("Bearer {input}.{signature}")
}

/// Whether `provider` posts its webhooks as a form; the others post JSON.
pub fn posts_forms(provider: &str) -> bool {
    matches!(provider, "Twilio" | "Telnyx" | "Plivo")
}

/// A webhook as a provider posts it: the body, and the headers it is signed with.
pub struct Webhook {
    pub path: String,
    pub content_type: &'static str,
    pub signed: Vec<(&'static str, String)>,
    pub body: String,
}

impl Webhook {
    /// The webhook `provider` posts to `path` with `fields`, signed with `secret`.
    pub fn by(
        provider: &str,
        secret: &str,
        path: &str,
        fields: &[(&'static str, &str)],
    ) -> Result<Self, BoxError> {
        if posts_forms(provider) {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            let form = form.extend_pairs(fields).finish();
            Self::signed_by(provider, secret, path, true, form)
        } else {
            let fields: BTreeMap<_, _> = fields.iter().copied().collect();
            Self::with_json(provider, secret, path, &json!(fields))
        }
    }

    /// The webhook `provider` posts to `path` with the JSON `body`, signed with `secret`.
    pub fn with_json(
        provider: &str,
        secret: &str,
        path: &str,
        body: &Value,
    ) -> Result<Self, BoxError> {
        Self::signed_by(provider, secret, path, false, body.to_string())
    }

    fn signed_by(
        provider: &str,
        secret: &str,
        path: &str,
        is_form: bool,
        body: String,
    ) -> Result<Self, BoxError> {
        let url = format!("{PUBLIC_BASE}/notification{path}");
        let mut params: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if is_form {
            for (name, value) in url::form_urlencoded::parse(body.as_bytes()).into_owned() {
                params.entry(name).or_default().push(value);
            }
        }
        let signed = match provider {
            "Twilio" => vec![(
                "x-twilio-signature",
                compute_twilio_signature(secret, &url, &params),
            )],
            "Telnyx" => {
                let now = chrono::Utc::now().timestamp();
                let signature = telnyx_key(secret)?.sign(format!("{now}|{body}").as_bytes());
                vec![
                    ("telnyx-timestamp", now.to_string()),
                    (
                        "telnyx-signature-ed25519",
                        STANDARD.encode(signature.as_ref()),
                    ),
                ]
            }
            "Vonage" => {
                let claims = json!({
                    "iat": chrono::Utc::now().timestamp(),
                    "iss": "Vonage",
                    "payload_hash": hex::encode(Sha256::digest(&body)),
                });
                vec![("authorization", vonage_authorization(&claims, secret))]
            }
            "Plivo" => {
                let posted: String = params
                    .iter()
                    .map(|(name, values)| format!("{name}{}", values.concat()))
                    .collect();
                let before = match (posted.is_empty(), url.contains('?')) {
                    (true, _) => "",
                    (false, true) => ".",
                    (false, false) => "?",
                };
                let signature = hmac_sha256(secret, &format!("{url}{before}{posted}.nonce-1"));
                vec![
                    ("x-plivo-signature-v3", STANDARD.encode(signature)),
                    ("x-plivo-signature-v3-nonce", "nonce-1".to_owned()),
                ]
            }
            _ => vec![(
                "x-oneuptime-signature",
                sign_sip_voice_gateway_payload(&body, secret),
            )],
        };
        Ok(Self {
            path: path.to_owned(),
            content_type: if is_form {
                "application/x-www-form-urlencoded"
            } else {
                "application/json"
            },
            signed,
            body,
        })
    }

    pub async fn post_to(&self, app: &Router) -> Result<Reply, BoxError> {
        let mut request = Request::builder()
            .method("POST")
            .uri(format!("/api/notification{}", self.path))
            .header(header::CONTENT_TYPE, self.content_type);
        for (name, value) in &self.signed {
            request = request.header(*name, value);
        }
        send(app, request.body(Body::from(self.body.clone()))?).await
    }
}
