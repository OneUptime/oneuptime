//! The access token of a gateway that wants one fetched first: by OAuth 2.0, or by a sign-in of
//! its own (Node `HttpTemplateTokenManager.ts`).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use http::{header, HeaderMap, HeaderName, HeaderValue, Method};
use ou_runtime::job_places::WaitsOutside;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::OnceCell;
use url::form_urlencoded;

use super::template::{at_path, text_of, Escape};
use super::{basic, http_url, method_named, Gateway};
use crate::voice_sms::provider_words::scrubbed_provider_text;
use crate::voice_sms::providers::asker::{credential, Asker, Purpose, Question};
use crate::voice_sms::providers::not_sent;
use crate::voice_sms::TelephonyError;

/// How long before its end a token is no longer used, and at most half its time.
const RENEWED_BEFORE: Duration = Duration::from_secs(30);
/// How long a token is used whose end the gateway does not say.
const DEFAULT_SECONDS: f64 = 300.0;
/// The longest a token is used, whatever the gateway says.
const MAX_SECONDS: f64 = 30.0 * 24.0 * 60.0 * 60.0;

const FORM: &str = "application/x-www-form-urlencoded";
const JSON: &str = "application/json";

/// A token, until it is to be fetched again.
#[derive(Clone)]
struct Kept {
    token: String,
    until: Instant,
}

/// One fetch of a token, and what came of it: whoever needs the token while it is fetched waits
/// for the same one.
type Fetch = Arc<OnceCell<Result<Kept, TelephonyError>>>;

/// The tokens in use, by what they were fetched with.
static TOKENS: LazyLock<Mutex<HashMap<String, Fetch>>> = LazyLock::new(Mutex::default);

fn is_usable(fetch: &Fetch) -> bool {
    match fetch.get() {
        None => true,
        Some(Ok(kept)) => Instant::now() < kept.until,
        Some(Err(_)) => false,
    }
}

/// The fetch whose token is good now, or a new one.
fn current(key: &str) -> Fetch {
    let mut tokens = TOKENS.lock();
    if let Some(fetch) = tokens.get(key).filter(|fetch| is_usable(fetch)) {
        return Arc::clone(fetch);
    }
    tokens.retain(|_, fetch| is_usable(fetch));
    let fetch = Fetch::default();
    tokens.insert(key.to_owned(), Arc::clone(&fetch));
    fetch
}

/// How the settings say a token is fetched and used.
pub(super) struct TokenSource {
    key: String,
    method: Method,
    url: String,
    headers: HeaderMap,
    body: Option<String>,
    /// What no text may show of the sign-in.
    basic: Option<String>,
    token_path: String,
    expiry_path: String,
    header: HeaderName,
    prefix: String,
}

/// A token in the header it is sent in, and the fetch it is of.
#[derive(Clone)]
pub(super) struct Token {
    pub(super) header: HeaderName,
    pub(super) value: HeaderValue,
    pub(super) text: String,
    fetch: Fetch,
}

impl TokenSource {
    /// Nothing when the settings have no token fetched.
    pub(super) fn of(gateway: &Gateway<'_>) -> Result<Option<Self>, TelephonyError> {
        let label = gateway.label();
        let refused = |why: &str| Err(gateway.refused(why));
        let saved = gateway.saved();
        let mode = saved.setting("tokenAuthMode");
        let is_oauth = match mode.as_deref() {
            None | Some("none") => return Ok(None),
            Some("oauth2-client-credentials") => true,
            Some("custom-login") => false,
            Some(_) => {
                return refused(
                    "Token Auth Mode must be none, oauth2-client-credentials, or custom-login.",
                );
            }
        };
        let url = saved.setting("tokenUrl").unwrap_or_default();
        if http_url(&url).is_none() {
            return refused(
                "Token Endpoint URL must be a valid http:// or https:// URL when token authentication is enabled.",
            );
        }
        let method = saved.setting("tokenMethod");
        let Some(method) = method_named(method.as_deref().unwrap_or("POST")) else {
            return refused("Token HTTP Method must be POST, GET, or PUT.");
        };
        let content_type = match saved.setting("tokenContentType").as_deref() {
            None if is_oauth => FORM,
            None | Some(JSON) => JSON,
            Some(FORM) => FORM,
            Some(_) => {
                return refused(
                    "Token Content-Type must be application/x-www-form-urlencoded or application/json.",
                );
            }
        };
        let name = saved.setting("tokenHeaderName");
        let name = name.as_deref().unwrap_or("Authorization");
        let Ok(header) = HeaderName::from_bytes(name.as_bytes()) else {
            return refused(&format!("Invalid Token Header Name \"{name}\"."));
        };
        let client_id = saved.setting("oauth2ClientId").unwrap_or_default();
        let client_secret = saved.password("oauth2ClientSecret").unwrap_or_default();
        if is_oauth && (client_id.is_empty() || client_secret.is_empty()) {
            return refused(
                "OAuth2 Client ID and Client Secret are required for oauth2-client-credentials authentication.",
            );
        }
        let sign_in = SignIn {
            is_oauth,
            client_id,
            client_secret,
            scope: saved.setting("oauth2Scope").unwrap_or_default(),
            template: saved.written("tokenBodyTemplate"),
        };
        let has_body = method != Method::GET;
        let basic = sign_in
            .takes_basic(gateway, has_body)
            .then(|| basic(&gateway.username, &gateway.password));
        let mut headers = HeaderMap::from_iter([(header::ACCEPT, HeaderValue::from_static(JSON))]);
        if let Some(basic) = &basic {
            headers.insert(
                header::AUTHORIZATION,
                credential(label, &format!("Basic {basic}"))?,
            );
        }
        if has_body {
            headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        let body = if has_body {
            Some(sign_in.body(gateway, content_type)?)
        } else {
            None
        };
        let token_path = saved.setting("tokenResponseJsonPath");
        let expiry_path = saved.setting("tokenExpiresInJsonPath");
        let source = Self {
            key: String::new(),
            method,
            url,
            headers,
            body,
            basic,
            token_path: token_path.unwrap_or_else(|| "access_token".to_owned()),
            expiry_path: expiry_path.unwrap_or_else(|| "expires_in".to_owned()),
            header,
            prefix: prefix_of(saved.saved("tokenHeaderPrefix")),
        };
        Ok(Some(Self {
            key: source.key_for(&gateway.message.config.account()),
            ..source
        }))
    }

    /// What tells one sign-in from another: the account, and all that is sent for the token.
    fn key_for(&self, account: &str) -> String {
        let mut hash = Sha256::new();
        for part in [
            account,
            self.method.as_str(),
            &self.url,
            self.body.as_deref().unwrap_or_default(),
            self.basic.as_deref().unwrap_or_default(),
            &self.token_path,
            &self.expiry_path,
        ] {
            hash.update((part.len() as u64).to_be_bytes());
            hash.update(part.as_bytes());
        }
        hex::encode(hash.finalize())
    }

    /// The token that is good now, fetched when there is none.
    pub(super) async fn token(
        &self,
        asker: &Asker,
        gateway: &Gateway<'_>,
    ) -> Result<Token, TelephonyError> {
        let fetch = current(&self.key);
        let kept = fetch
            .get_or_init(|| self.fetched(asker, gateway))
            .outside()
            .await
            .clone()?;
        let value = if self.prefix.is_empty() || self.prefix.ends_with([' ', '\t', ':', '=']) {
            format!("{}{}", self.prefix, kept.token)
        } else {
            format!("{} {}", self.prefix, kept.token)
        };
        Ok(Token {
            header: self.header.clone(),
            value: credential(gateway.label(), &value)?,
            text: kept.token,
            fetch,
        })
    }

    /// Has the next one who needs a token fetch another than `refused`, unless somebody did.
    pub(super) fn forget(&self, refused: &Token) {
        let mut tokens = TOKENS.lock();
        if tokens
            .get(&self.key)
            .is_some_and(|fetch| Arc::ptr_eq(fetch, &refused.fetch))
        {
            tokens.remove(&self.key);
        }
    }

    async fn fetched(&self, asker: &Asker, gateway: &Gateway<'_>) -> Result<Kept, TelephonyError> {
        let label = gateway.label();
        let asked = Instant::now();
        let Some(url) = http_url(&self.url) else {
            return Err(gateway.refused("Token Endpoint URL is not valid."));
        };
        let provider = format!("{label} Token");
        let question = Question {
            provider: &provider,
            purpose: Purpose::Answer,
            method: self.method.clone(),
            url,
            headers: self.headers.clone(),
            body: self.body.clone(),
            server: gateway.server(),
            timeout: gateway.timeout(),
        };
        let answer = asker.ask(&self.key, question).await?;
        if !answer.status.is_success() {
            let status = answer.status.as_u16();
            let mut secrets = gateway.message.config.secrets();
            secrets.extend(self.basic.as_deref());
            tracing::warn!(
                provider,
                status,
                answer = %scrubbed_provider_text(&answer.text, &secrets),
                "a gateway gave no access token"
            );
            return Err(not_sent(
                gateway.message.config,
                answer.status,
                format!("{label}: Token endpoint returned HTTP {status}."),
            ));
        }
        let answered: Value = serde_json::from_str(&answer.text).unwrap_or_default();
        let Some(token) = at_path(&answered, &self.token_path) else {
            return Err(gateway.refused(&format!(
                "Token endpoint response did not include a token at \"{}\".",
                self.token_path
            )));
        };
        let seconds = at_path(&answered, &self.expiry_path)
            .map(|seconds| ou_config::js::number(&seconds))
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .unwrap_or(DEFAULT_SECONDS);
        let good_for = Duration::from_secs_f64(seconds.min(MAX_SECONDS));
        let used_for = good_for - RENEWED_BEFORE.min(good_for / 2);
        Ok(Kept {
            token,
            until: asked + used_for,
        })
    }
}

/// What is written before a token in its header.
fn prefix_of(saved: Option<&Value>) -> String {
    match saved {
        None | Some(Value::Null) => "Bearer ".to_owned(),
        Some(prefix) => text_of(prefix),
    }
}

/// Who signs in, and with what.
struct SignIn {
    is_oauth: bool,
    client_id: String,
    client_secret: String,
    scope: String,
    template: Option<String>,
}

impl SignIn {
    /// Whether the user and the password go in a header: with a request that has no body, and
    /// beside a body of a sign-in that does not name them (such as Wazo's).
    fn takes_basic(&self, gateway: &Gateway<'_>, has_body: bool) -> bool {
        let names_password = |template: &String| {
            template.match_indices("{{").any(|(at, _)| {
                let name = template[at + 2..].trim_start();
                name.strip_prefix("password").is_some_and(|rest| {
                    !rest.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
                })
            })
        };
        let is_wanted = match &self.template {
            _ if !has_body => true,
            Some(template) => !self.is_oauth && !names_password(template),
            None => false,
        };
        is_wanted && !gateway.username.is_empty() && !gateway.password.is_empty()
    }

    fn body<'a>(
        &'a self,
        gateway: &'a Gateway<'_>,
        content_type: &str,
    ) -> Result<String, TelephonyError> {
        let (username, password) = (&gateway.username, &gateway.password);
        if let Some(template) = &self.template {
            let either = |one: &'a str, other: &'a str| if one.is_empty() { other } else { one };
            let values = [
                ("username", either(username, &self.client_id)),
                ("password", either(password, &self.client_secret)),
                ("authToken", &gateway.auth_token),
                ("clientId", &self.client_id),
                ("clientSecret", &self.client_secret),
                ("scope", &self.scope),
            ];
            return gateway.filled(template, &values, Escape::of_type(content_type));
        }
        let fields: Vec<(&str, &str)> = if self.is_oauth {
            vec![
                ("grant_type", "client_credentials"),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
                ("scope", &self.scope),
            ]
        } else {
            vec![
                ("username", username),
                ("password", password),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ]
        };
        let filled = fields.into_iter().filter(|(_, value)| !value.is_empty());
        if content_type == FORM {
            return Ok(form_urlencoded::Serializer::new(String::new())
                .extend_pairs(filled)
                .finish());
        }
        let filled: Map<String, Value> = filled
            .map(|(name, value)| (name.to_owned(), value.into()))
            .collect();
        Ok(Value::Object(filled).to_string())
    }
}
