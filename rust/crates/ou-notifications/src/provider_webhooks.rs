//! The webhooks of the providers of calls, SMS and WhatsApp messages as those post them, signed
//! as each signs its own: for the tests of who may report on a call, and of what a pressed key
//! does.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer as _;
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::hmac;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Request};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use md5::Md5;
use ou_cache::CacheBackend;
use ou_db_pg::DbError;
use ou_http_kit::sign_oneuptime_webhook;
use parking_lot::RwLock;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::twilio_requests::{expected_twilio_signature, TwilioAccountSource, TwilioSigner};
use crate::voice_sms::sign_sip_voice_gateway_payload;

/// The address the app is known by, which the providers sign for.
pub const PUBLIC_BASE: &str = "https://oneuptime.example.com";

/// Why something could not be signed, in words that the error of any test can be made of.
type Failure = String;

/// The key pair that stands for `secret` where a provider signs with one (Telnyx).
fn telnyx_key(secret: &str) -> Result<Ed25519KeyPair, Failure> {
    Ed25519KeyPair::from_seed_unchecked(&Sha256::digest(secret)).map_err(|error| error.to_string())
}

/// What an account has as Telnyx' public key, whose webhooks are signed with `secret`.
pub fn telnyx_public_key(secret: &str) -> Result<String, Failure> {
    Ok(STANDARD.encode(telnyx_key(secret)?.public_key().as_ref()))
}

/// A private key of an application of Vonage, as its dashboard gives it.
pub fn vonage_private_key() -> Result<String, Unspecified> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    Ok(format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----",
        STANDARD.encode(key.as_der()?.as_ref())
    ))
}

fn hmac_sha256(secret: &[u8], input: &str) -> Vec<u8> {
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret);
    hmac::sign(&key, input.as_bytes()).as_ref().to_vec()
}

/// The account that Twilio's webhooks name, unless their fields name another.
const TWILIO_ACCOUNT: (&str, &str) = ("AccountSid", "AC1");

/// The Twilio accounts of a server kept in memory: none until they are added.
#[derive(Debug, Default)]
pub struct InMemoryTwilioAccounts {
    projects: RwLock<HashMap<String, Vec<TwilioSigner>>>,
    server: RwLock<Option<TwilioSigner>>,
}

impl InMemoryTwilioAccounts {
    /// No accounts.
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds one of a project's Twilio accounts.
    pub fn add_project_account(&self, project_id: &str, account: TwilioSigner) {
        self.projects
            .write()
            .entry(project_id.to_lowercase())
            .or_default()
            .push(account);
    }

    /// Sets, or clears, the server's own account.
    pub fn set_server_account(&self, account: Option<TwilioSigner>) {
        *self.server.write() = account;
    }
}

#[async_trait]
impl TwilioAccountSource for InMemoryTwilioAccounts {
    async fn project_accounts(&self, project_id: &str) -> Result<Vec<TwilioSigner>, DbError> {
        let projects = self.projects.read();
        let accounts = projects.get(&project_id.to_lowercase()).cloned();
        Ok(accounts.unwrap_or_default())
    }

    async fn server_account(&self) -> Result<Option<TwilioSigner>, DbError> {
        Ok(self.server.read().clone())
    }
}

/// The `X-Twilio-Signature` of a request to `url` that posts `form`.
pub fn compute_twilio_signature(
    auth_token: &str,
    url: &str,
    form: &BTreeMap<String, Vec<String>>,
) -> String {
    let posted = form.iter().flat_map(|(name, values)| {
        let named = |value: &String| (name.clone(), value.clone());
        values.iter().map(named)
    });
    expected_twilio_signature(auth_token, url, &posted.collect::<Vec<_>>())
}

/// What OneUptime Health reads of one kind of Twilio's callbacks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CountedCallbacks {
    /// How many were refused in this hour and the last.
    pub refused: u64,
    /// Why the last one was refused.
    pub last_refusal: Option<String>,
    pub is_one_taken: bool,
}

/// What is counted at `now` of the callbacks that OneUptime Health calls `kind`, in the keys it
/// reads (`ou_admin::twilio_callbacks`).
pub async fn twilio_callbacks_counted(
    cache: &dyn CacheBackend,
    kind: &str,
    now: DateTime<Utc>,
) -> Result<CountedCallbacks, Failure> {
    let read = async |key: String| cache.get(&key).await.map_err(|error| error.to_string());
    let hour = now.timestamp() / 3600;
    let mut refused = 0;
    for hour in [hour - 1, hour] {
        let count = read(format!("twilio-callbacks-refusals-{kind}-{hour}")).await?;
        let count = count.map(|count| count.parse::<u64>()).transpose();
        refused += count.map_err(|error| error.to_string())?.unwrap_or(0);
    }
    let refusal = read(format!("twilio-callbacks-last-refusal-{kind}")).await?;
    let refusal = refusal.map(|event| serde_json::from_str::<Value>(&event));
    let refusal = refusal.transpose().map_err(|error| error.to_string())?;
    let taken = read(format!("twilio-callbacks-last-accepted-{kind}")).await?;
    Ok(CountedCallbacks {
        refused,
        last_refusal: refusal.and_then(|event| event["reason"].as_str().map(str::to_owned)),
        is_one_taken: taken.is_some(),
    })
}

/// Vonage's `Authorization` for these claims.
pub fn vonage_authorization(claims: &Value, secret: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"HS256","typ":"JWT"}"#);
    let input = format!("{header}.{}", URL_SAFE_NO_PAD.encode(claims.to_string()));
    let signature = URL_SAFE_NO_PAD.encode(hmac_sha256(secret.as_bytes(), &input));
    format!("Bearer {input}.{signature}")
}

/// Whether `provider` posts its webhooks as a form; the others post JSON.
pub fn posts_forms(provider: &str) -> bool {
    matches!(provider, "Twilio" | "Telnyx" | "Plivo")
}

/// A webhook as a provider posts it: the body, and the headers it is signed with.
#[derive(Debug, Clone)]
pub struct Webhook {
    pub path: String,
    pub content_type: &'static str,
    pub signed: Vec<(&'static str, String)>,
    pub body: String,
}

impl Webhook {
    /// The webhook `provider` posts to `path` with `fields`, signed with `secret`: for Sinch, an
    /// application's key and its secret with a colon between them.
    pub fn by(
        provider: &str,
        secret: &str,
        path: &str,
        fields: &[(&'static str, &str)],
    ) -> Result<Self, Failure> {
        if posts_forms(provider) {
            let names_its_account = fields.iter().any(|(name, _)| *name == TWILIO_ACCOUNT.0);
            let account = (provider == "Twilio" && !names_its_account).then_some(TWILIO_ACCOUNT);
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            let form = form.extend_pairs(account).extend_pairs(fields).finish();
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
    ) -> Result<Self, Failure> {
        Self::signed_by(provider, secret, path, false, body.to_string())
    }

    fn signed_by(
        provider: &str,
        secret: &str,
        path: &str,
        is_form: bool,
        body: String,
    ) -> Result<Self, Failure> {
        let url = format!("{PUBLIC_BASE}/notification{path}");
        let content_type = if is_form {
            "application/x-www-form-urlencoded"
        } else {
            "application/json"
        };
        let mut params: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if is_form {
            for (name, value) in url::form_urlencoded::parse(body.as_bytes()).into_owned() {
                params.entry(name).or_default().push(value);
            }
        }
        let now = Utc::now();
        let signed = match provider {
            "Twilio" => vec![(
                "x-twilio-signature",
                compute_twilio_signature(secret, &url, &params),
            )],
            "Telnyx" => {
                let now = now.timestamp();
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
                    "iat": now.timestamp(),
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
                let (address, query) = url.split_once('?').unwrap_or((&url, ""));
                let mut query: Vec<&str> = query.split('&').collect();
                query.sort_unstable();
                let query = query.join("&");
                let signed = match (query.is_empty(), posted.is_empty()) {
                    (true, true) => format!("{address}.nonce-1"),
                    (false, true) => format!("{address}?{query}.nonce-1"),
                    (true, false) => format!("{address}?{posted}.nonce-1"),
                    (false, false) => format!("{address}?{query}.{posted}.nonce-1"),
                };
                let signature = hmac_sha256(secret.as_bytes(), &signed);
                vec![
                    ("x-plivo-signature-v3", STANDARD.encode(signature)),
                    ("x-plivo-signature-v3-nonce", "nonce-1".to_owned()),
                ]
            }
            "Sinch" => {
                let (key, secret) = secret.split_once(':').ok_or("no application of Sinch")?;
                let now = now.to_rfc3339_opts(SecondsFormat::Secs, true);
                let secret = STANDARD.decode(secret).map_err(|error| error.to_string())?;
                let url = url::Url::parse(&url).map_err(|error| error.to_string())?;
                let hash = STANDARD.encode(Md5::digest(&body));
                let signed = format!(
                    "POST\n{hash}\n{content_type}\nx-timestamp:{now}\n{}",
                    url.path()
                );
                let signature = STANDARD.encode(hmac_sha256(&secret, &signed));
                vec![
                    ("x-timestamp", now),
                    ("authorization", format!("application {key}:{signature}")),
                ]
            }
            "WhatsApp" => vec![(
                "x-hub-signature-256",
                sign_oneuptime_webhook(secret, body.as_bytes()),
            )],
            _ => vec![(
                "x-oneuptime-signature",
                sign_sip_voice_gateway_payload(&body, secret),
            )],
        };
        Ok(Self {
            path: path.to_owned(),
            content_type,
            signed,
            body,
        })
    }

    /// The request the app gets behind its proxy.
    pub fn request(&self) -> Result<Request<Body>, axum::http::Error> {
        let mut request = Request::builder()
            .method("POST")
            .uri(format!("/api/notification{}", self.path))
            .header(header::CONTENT_TYPE, self.content_type);
        for (name, value) in &self.signed {
            request = request.header(*name, value);
        }
        request.body(Body::from(self.body.clone()))
    }
}
