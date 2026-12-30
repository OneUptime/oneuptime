//! The access token of an OAuth 2.0 workflow variable, asked of the identity provider the
//! variable names (Node's `OAuth2TokenClient` and `WorkflowVariableOAuthToken`).
//!
//! [`build_token_request`] and [`parse_token_response`] are the token request of RFC 6749
//! section 4.4 (client credentials) and section 6 (refresh token), and what its answer
//! says: they know nothing of workflow variables. [`PinnedTokenTransport`] sends the request
//! as Node's egress guard does: the token URL is checked, and the addresses it resolves to
//! are the ones dialled, so no loopback, link-local or cloud metadata address (nor, on
//! SaaS, any private one) is asked for a client secret or a refresh token; redirects are
//! never followed.
//!
//! [`PgOAuth2TokenRefresher`] hands a run the variable's token (`getAccessToken`): it holds
//! the variable's lock (`mutex:workflow-variable-oauth-token-<id>`, in Valkey, which every
//! replica shares), reads the variable again - another run may have just fetched a token
//! that will do - and otherwise asks for a new one, which it stores on the variable with
//! when it expires and the refresh token the provider rotated to. A refresh that fails is
//! written on the variable (its Access Token card says why) and fails with the reason.

use std::collections::BTreeMap;
use std::fmt;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use http::header::{HeaderName, HeaderValue};
use http::{HeaderMap, Method};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::{find_table, relation_id, DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_http_kit::{
    not_sent, CertificateCheck, PinnedRequest, PinnedRequestError, RetryConfig, SsrfPolicy,
    TlsOptions,
};
use ou_notifications::email_words::{replace_html_markup_as, HtmlMarkupReading};
use ou_sandbox::TokioDnsLookup;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use serde_json::{Map, Value};
use url::Url;
use uuid::Uuid;

use crate::chat_webhook::{failure_code, ANSWER_TOO_LARGE};
use crate::egress_target::allowed_server_addresses;
use crate::hooks;
use crate::principal::RunAsKind;
use crate::run_as::{self, RunAsAction};
use crate::template::{OAuth2TokenRefresher, OAuth2TokenUpdate, RefreshNowRefusal};
use crate::types::{WorkflowError, WorkflowVariable};

/// How long a token request may take (`OAUTH2_TOKEN_REQUEST_TIMEOUT_IN_MS`).
pub const OAUTH2_TOKEN_REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// The largest answer a token endpoint may give (`OAUTH2_TOKEN_RESPONSE_MAX_BYTES`): a token
/// response is a few kilobytes.
pub const OAUTH2_TOKEN_RESPONSE_MAX_BYTES: usize = 1024 * 1024;

/// How much of an unexpected answer an error message quotes (`RESPONSE_EXCERPT_MAX_LENGTH`).
const RESPONSE_EXCERPT_MAX_LENGTH: usize = 300;

/// Secrets shorter than this are not taken out of messages (`MIN_REDACTABLE_SECRET_LENGTH`).
const MIN_REDACTABLE_SECRET_LENGTH: usize = 4;

/// What a variable's lock is named after (`WORKFLOW_VARIABLE_OAUTH_LOCK_NAMESPACE`).
pub const WORKFLOW_VARIABLE_OAUTH_LOCK_NAMESPACE: &str = "workflow-variable-oauth-token";

/// How long a held lock lasts, and how long a waiter waits for it (`LOCK_TIMEOUT_IN_MS`,
/// `LOCK_ACQUIRE_TIMEOUT_IN_MS`): longer than one token request.
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// How often a waiter tries for the lock (`LOCK_RETRY_INTERVAL_IN_MS`).
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(100);

/// What the refresh error column keeps (`MAX_REFRESH_ERROR_LENGTH`).
const MAX_REFRESH_ERROR_LENGTH: usize = 2000;

/// How long before it expires a token is fetched again (`OAUTH2_TOKEN_REFRESH_SKEW_IN_MS`).
const OAUTH2_TOKEN_REFRESH_SKEW_SECS: i64 = 60;

/// The token request's own parameters, never an additional one
/// (`RESERVED_OAUTH2_TOKEN_REQUEST_PARAMETERS`).
const RESERVED_PARAMETERS: [&str; 5] = [
    "grant_type",
    "client_id",
    "client_secret",
    "refresh_token",
    "scope",
];

/// `encodeURIComponent`: every character but `A-Z a-z 0-9 - _ . ! ~ * ' ( )` escaped.
const URI_COMPONENT: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'!')
    .remove(b'~')
    .remove(b'*')
    .remove(b'\'')
    .remove(b'(')
    .remove(b')');

/// The columns of a variable a token is fetched with.
const TOKEN_COLUMNS: [&str; 14] = [
    "_id",
    "name",
    "variableType",
    "oauthGrantType",
    "oauthTokenUrl",
    "oauthClientId",
    "oauthClientSecret",
    "oauthRefreshToken",
    "oauthScope",
    "oauthAdditionalParameters",
    "oauthClientAuthenticationMethod",
    "oauthAccessToken",
    "oauthAccessTokenExpiresAt",
    "oauthLastRefreshedAt",
];

/// `WorkflowVariableType.OAuth2`.
const OAUTH2_VARIABLE_TYPE: &str = "OAuth 2.0";

/// What a refusal calls the token URL (`targetLabel`).
const TOKEN_URL_LABEL: &str = "OAuth token URL";

/// How a token is asked for (`OAuth2GrantType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuth2GrantType {
    /// RFC 6749 section 4.4: the client's own id and secret.
    ClientCredentials,
    /// RFC 6749 section 6: a refresh token the provider issued.
    RefreshToken,
}

impl OAuth2GrantType {
    /// The grant type a variable stores, or `None` for one there is not.
    pub fn parse(stored: &str) -> Option<Self> {
        match stored {
            "Client Credentials" => Some(Self::ClientCredentials),
            "Refresh Token" => Some(Self::RefreshToken),
            _ => None,
        }
    }

    /// As Node names it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ClientCredentials => "Client Credentials",
            Self::RefreshToken => "Refresh Token",
        }
    }
}

/// How the client proves who it is (`OAuth2ClientAuthenticationMethod`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum OAuth2ClientAuthentication {
    /// Its id and secret in an `Authorization: Basic` header: the default.
    #[default]
    BasicHeader,
    /// Its id and secret among the form's fields.
    RequestBody,
}

impl OAuth2ClientAuthentication {
    /// The method a variable stores; the default for none, or one there is not.
    pub fn parse(stored: Option<&str>) -> Self {
        match stored {
            Some("Request Body") => Self::RequestBody,
            _ => Self::BasicHeader,
        }
    }
}

/// What a token is asked for with (`OAuth2TokenRequestConfig`).
#[derive(Clone, Default)]
pub struct OAuth2TokenRequestConfig {
    /// How the token is asked for, as the variable stores it; `None` for none.
    pub grant_type: Option<String>,
    /// The identity provider's token endpoint.
    pub token_url: String,
    /// The client's id.
    pub client_id: String,
    /// The client's secret, if it has one.
    pub client_secret: Option<String>,
    /// The refresh token, for the Refresh Token grant.
    pub refresh_token: Option<String>,
    /// The scope asked for.
    pub scope: Option<String>,
    /// The provider's own extra fields, by name.
    pub additional_parameters: BTreeMap<String, String>,
    /// How the client proves who it is.
    pub client_authentication: OAuth2ClientAuthentication,
}

impl fmt::Debug for OAuth2TokenRequestConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuth2TokenRequestConfig")
            .field("grant_type", &self.grant_type)
            .field("token_url", &self.token_url)
            .field("client_id", &self.client_id)
            .field("has_client_secret", &self.client_secret.is_some())
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("scope", &self.scope)
            .field("additional_parameters", &self.additional_parameters.keys())
            .field("client_authentication", &self.client_authentication)
            .finish()
    }
}

/// A token request, ready to send (`OAuth2TokenHttpRequest`).
#[derive(Clone, PartialEq, Eq)]
pub struct OAuth2TokenHttpRequest {
    /// Where it goes.
    pub url: String,
    /// Its headers, in order.
    pub headers: Vec<(String, String)>,
    /// Its form fields, in order, sent as `application/x-www-form-urlencoded`.
    pub body: Vec<(String, String)>,
    /// How long it may take.
    pub timeout: Duration,
}

impl fmt::Debug for OAuth2TokenHttpRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = |fields: &[(String, String)]| -> Vec<String> {
            fields.iter().map(|(name, _)| name.clone()).collect()
        };
        f.debug_struct("OAuth2TokenHttpRequest")
            .field("url", &self.url)
            .field("headers", &names(&self.headers))
            .field("body", &names(&self.body))
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl OAuth2TokenHttpRequest {
    /// The form, encoded as `URLSearchParams` encodes it.
    pub fn form(&self) -> String {
        let mut form = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in &self.body {
            form.append_pair(name, value);
        }
        form.finish()
    }

    /// The value of the header `name`, in any case.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(held, _)| held.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }

    /// The value of the form field `name`.
    pub fn field(&self, name: &str) -> Option<&str> {
        self.body
            .iter()
            .find(|(held, _)| held == name)
            .map(|(_, value)| value.as_str())
    }
}

/// What a token endpoint answered (`OAuth2TokenHttpResponse`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OAuth2TokenHttpResponse {
    /// Its status.
    pub status: u16,
    /// Its body, as text.
    pub body_text: String,
    /// Its headers, by lowercase name.
    pub headers: BTreeMap<String, String>,
}

/// A token the identity provider issued (`OAuth2TokenResult`).
#[derive(Clone, PartialEq, Eq)]
pub struct OAuth2TokenResult {
    /// The access token.
    pub access_token: String,
    /// Its type, if the provider said.
    pub token_type: Option<String>,
    /// When it expires: `None` when neither `expires_in` nor a JWT `exp` claim says.
    pub expires_at: Option<DateTime<Utc>>,
    /// The refresh token the provider issued with it, if any: one that rotates its refresh
    /// tokens invalidates the one just used, so this one must be kept.
    pub refresh_token: Option<String>,
    /// The scope granted, if the provider said.
    pub scope: Option<String>,
}

impl fmt::Debug for OAuth2TokenResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuth2TokenResult")
            .field("access_token", &"[REDACTED]")
            .field("token_type", &self.token_type)
            .field("expires_at", &self.expires_at)
            .field("has_refresh_token", &self.refresh_token.is_some())
            .field("scope", &self.scope)
            .finish()
    }
}

/// A token request that gave no token (`OAuth2TokenRequestException`): its message is for
/// the person who set the variable up, and never holds the client secret, the refresh
/// token or an access token.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct OAuth2TokenRequestError {
    /// Why.
    pub message: String,
    /// The provider's OAuth `error` code (`invalid_grant`, ...), if it gave one.
    pub oauth_error_code: Option<String>,
}

impl OAuth2TokenRequestError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            oauth_error_code: None,
        }
    }
}

/// `redactSecrets`: `text` with each secret of at least four characters taken out, the
/// longest first, as it is and as `encodeURIComponent` writes it.
fn redact_secrets(text: &str, secrets: &[Option<&str>]) -> String {
    let mut usable: Vec<&str> = secrets
        .iter()
        .flatten()
        .copied()
        .filter(|secret| secret.encode_utf16().count() >= MIN_REDACTABLE_SECRET_LENGTH)
        .collect();
    usable.sort_by_key(|secret| std::cmp::Reverse(secret.encode_utf16().count()));
    let mut result = text.to_string();
    for secret in usable {
        result = result.replace(secret, "[REDACTED]");
        let encoded = utf8_percent_encode(secret, URI_COMPONENT).to_string();
        if encoded != secret {
            result = result.replace(&encoded, "[REDACTED]");
        }
    }
    result
}

/// Whether a character parts words (`isGap`): a control character or whitespace.
fn is_gap(c: char) -> bool {
    let code = u32::from(c);
    code <= 0x1f || code == 0x7f || is_js_space(c)
}

/// `\s` as JavaScript reads it.
fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `collapseGaps`: the words of `text`, one space between each, read only until more than
/// `longest` UTF-16 units are kept.
fn collapse_gaps(text: &str, longest: usize) -> String {
    let mut collapsed = String::new();
    let mut length = 0;
    for word in text.split(is_gap).filter(|word| !word.is_empty()) {
        if !collapsed.is_empty() {
            collapsed.push(' ');
            length += 1;
        }
        collapsed.push_str(word);
        length += word.encode_utf16().count();
        if length > longest {
            break;
        }
    }
    collapsed
}

/// `toExcerpt`: a readable, bounded quote of an answer - secrets out first, then its markup
/// read out as a browser reads it, its whitespace collapsed, and cut at 300 characters.
fn to_excerpt(text: &str, secrets: &[Option<&str>]) -> String {
    let reading = HtmlMarkupReading {
        less_than_as_text: true,
        raw_text_elements: true,
    };
    let plain = collapse_gaps(
        &replace_html_markup_as(&redact_secrets(text, secrets), |_| " ".to_string(), reading),
        RESPONSE_EXCERPT_MAX_LENGTH,
    );
    if plain.encode_utf16().count() <= RESPONSE_EXCERPT_MAX_LENGTH {
        return plain;
    }
    let mut cut = String::new();
    let mut length = 0;
    for c in plain.chars() {
        length += c.len_utf16();
        if length > RESPONSE_EXCERPT_MAX_LENGTH {
            break;
        }
        cut.push(c);
    }
    format!("{cut}…")
}

/// What to do about the error codes RFC 6749 section 5.2 defines (`getOAuthErrorHint`).
fn oauth_error_hint(error_code: &str, grant_type: Option<OAuth2GrantType>) -> String {
    let grant = grant_type.map_or("", OAuth2GrantType::as_str);
    match error_code {
        "invalid_client" => "Check the client ID and client secret. If they are right, switch Client Authentication between HTTP Basic Header and Request Body - some providers accept only one of them.".to_string(),
        "invalid_grant" if grant_type == Some(OAuth2GrantType::RefreshToken) => "The refresh token was rejected: it may have expired, been revoked, or already been used. Get a new one from your identity provider and save it with Update Credentials.".to_string(),
        "invalid_grant" => "The identity provider rejected the grant. Check that this client is allowed to use the client credentials grant.".to_string(),
        "invalid_scope" => "Check the scope. It must be one your identity provider knows and has granted to this client.".to_string(),
        "unauthorized_client" => format!("This client is not allowed to use the {grant} grant. Enable it for the application in your identity provider."),
        "unsupported_grant_type" => format!("This token endpoint does not support the {grant} grant."),
        "invalid_request" => "The identity provider says the request is missing or repeats a parameter. Check the additional parameters and the scope.".to_string(),
        _ => String::new(),
    }
}

/// Sets `name` to `value` in `fields`, where it already is, else at the end (a JavaScript
/// object's assignment).
fn set_field(fields: &mut Vec<(String, String)>, name: &str, value: String) {
    match fields.iter_mut().find(|(held, _)| held == name) {
        Some(field) => field.1 = value,
        None => fields.push((name.to_string(), value)),
    }
}

/// The token request `config` makes (`buildTokenRequest`).
///
/// # Errors
///
/// When the config cannot make one: no token URL, no client ID, no secret for the Client
/// Credentials grant, no refresh token for the Refresh Token grant, or a grant there is not.
pub fn build_token_request(
    config: &OAuth2TokenRequestConfig,
    timeout: Duration,
) -> Result<OAuth2TokenHttpRequest, OAuth2TokenRequestError> {
    let client_id = config.client_id.trim();
    let client_secret = config.client_secret.as_deref().unwrap_or_default();
    if config.token_url.trim().is_empty() {
        return Err(OAuth2TokenRequestError::new("The token URL is not set."));
    }
    if client_id.is_empty() {
        return Err(OAuth2TokenRequestError::new("The client ID is not set."));
    }
    // The provider's extras first, so nothing below is overwritten by them.
    let mut body: Vec<(String, String)> = Vec::new();
    for (name, value) in &config.additional_parameters {
        if name.is_empty() || RESERVED_PARAMETERS.contains(&name.to_lowercase().as_str()) {
            continue;
        }
        set_field(&mut body, name, value.clone());
    }
    match config
        .grant_type
        .as_deref()
        .and_then(OAuth2GrantType::parse)
    {
        Some(OAuth2GrantType::ClientCredentials) => {
            if client_secret.is_empty() {
                return Err(OAuth2TokenRequestError::new(
                    "The client secret is not set. The Client Credentials grant needs one.",
                ));
            }
            set_field(&mut body, "grant_type", "client_credentials".to_string());
        }
        Some(OAuth2GrantType::RefreshToken) => {
            let refresh_token = config
                .refresh_token
                .as_deref()
                .filter(|token| !token.is_empty())
                .ok_or_else(|| {
                    OAuth2TokenRequestError::new(
                        "The refresh token is not set. Save one with Update Credentials.",
                    )
                })?;
            set_field(&mut body, "grant_type", "refresh_token".to_string());
            set_field(&mut body, "refresh_token", refresh_token.to_string());
        }
        None => {
            let named = config.grant_type.as_deref().unwrap_or("undefined");
            return Err(OAuth2TokenRequestError::new(format!(
                "Unsupported OAuth grant type: {named}."
            )));
        }
    }
    let scope = config.scope.as_deref().unwrap_or_default().trim();
    if !scope.is_empty() {
        set_field(&mut body, "scope", scope.to_string());
    }
    let mut headers = vec![
        ("Accept".to_string(), "application/json".to_string()),
        (
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        ),
    ];
    if client_secret.is_empty() {
        // A public client names itself and proves nothing more (RFC 6749 section 6).
        set_field(&mut body, "client_id", client_id.to_string());
    } else if config.client_authentication == OAuth2ClientAuthentication::RequestBody {
        set_field(&mut body, "client_id", client_id.to_string());
        set_field(&mut body, "client_secret", client_secret.to_string());
    } else {
        // RFC 6749 section 2.3.1: each form-encoded before they are joined.
        let credentials = format!(
            "{}:{}",
            utf8_percent_encode(client_id, URI_COMPONENT),
            utf8_percent_encode(client_secret, URI_COMPONENT)
        );
        headers.push((
            "Authorization".to_string(),
            format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(credentials)
            ),
        ));
    }
    Ok(OAuth2TokenHttpRequest {
        url: config.token_url.trim().to_string(),
        headers,
        body,
        timeout,
    })
}

/// The answer's body as fields (`parseBody`): a JSON object, or a form-encoded body, which
/// older endpoints send whatever `Accept` says.
fn parse_body(response: &OAuth2TokenHttpResponse) -> Option<Map<String, Value>> {
    let text = response.body_text.trim();
    if text.is_empty() {
        return None;
    }
    if let Ok(parsed) = serde_json::from_str::<Value>(text) {
        return match parsed {
            Value::Object(fields) => Some(fields),
            _ => None,
        };
    }
    let content_type = response
        .headers
        .get("content-type")
        .map(String::as_str)
        .unwrap_or_default();
    let form_encoded = content_type.contains("application/x-www-form-urlencoded")
        || text.starts_with("access_token=")
        || text.starts_with("error=");
    form_encoded.then(|| {
        url::form_urlencoded::parse(text.as_bytes())
            .map(|(name, value)| (name.into_owned(), Value::String(value.into_owned())))
            .collect()
    })
}

/// What a token endpoint's answer says (`parseTokenResponse`).
///
/// # Errors
///
/// When it gives no token: a redirect, an OAuth error (from any status), any other status
/// that is not 2xx, or a 2xx without an `access_token` - each in words that say what to fix.
pub fn parse_token_response(
    response: &OAuth2TokenHttpResponse,
    grant_type: Option<OAuth2GrantType>,
    now: DateTime<Utc>,
    secrets: &[Option<&str>],
) -> Result<OAuth2TokenResult, OAuth2TokenRequestError> {
    let status = response.status;
    if (300..400).contains(&status) {
        let location = response
            .headers
            .get("location")
            .map(String::as_str)
            .unwrap_or_default();
        let to = match location.is_empty() {
            true => String::new(),
            false => format!(" to {}", to_excerpt(location, secrets)),
        };
        return Err(OAuth2TokenRequestError::new(redact_secrets(
            &format!(
                "The token endpoint answered with a redirect (HTTP {status}){to}. OneUptime does not follow redirects on token requests; set the Token URL to the address the token endpoint actually answers on."
            ),
            secrets,
        )));
    }
    let body = parse_body(response);
    let field = |name: &str| body.as_ref().and_then(|body| body.get(name));
    let text_field = |name: &str| {
        field(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let access_token = text_field("access_token");
    let successful = (200..300).contains(&status);
    let Some(access_token) = access_token.filter(|_| successful) else {
        if let Some(error_code) = text_field("error") {
            let mut message = format!(
                "The token endpoint refused the request (HTTP {status}): {}",
                to_excerpt(&error_code, secrets)
            );
            if let Some(description) = field("error_description")
                .and_then(Value::as_str)
                .filter(|description| !description.trim().is_empty())
            {
                message.push_str(&format!(" - {}", to_excerpt(description, secrets)));
            }
            message.push('.');
            let hint = oauth_error_hint(&error_code, grant_type);
            if !hint.is_empty() {
                message.push(' ');
                message.push_str(&hint);
            }
            return Err(OAuth2TokenRequestError {
                message: redact_secrets(&message, secrets),
                oauth_error_code: Some(error_code),
            });
        }
        if !successful {
            let excerpt = to_excerpt(&response.body_text, secrets);
            let said = match excerpt.is_empty() {
                true => " with an empty body".to_string(),
                false => format!(": {excerpt}"),
            };
            return Err(OAuth2TokenRequestError::new(redact_secrets(
                &format!("The token endpoint answered HTTP {status}{said}. Check the Token URL."),
                secrets,
            )));
        }
        let message = match body {
            Some(_) => "The token endpoint answered without an access_token. Check that the Token URL is your identity provider's token endpoint and not its authorization or discovery endpoint.".to_string(),
            None => {
                let said = match response.body_text.is_empty() {
                    true => " (the body was empty)".to_string(),
                    false => format!(": {}", to_excerpt(&response.body_text, secrets)),
                };
                format!("The token endpoint did not answer with JSON{said}. Check the Token URL.")
            }
        };
        return Err(OAuth2TokenRequestError::new(redact_secrets(
            &message, secrets,
        )));
    };
    Ok(OAuth2TokenResult {
        expires_at: compute_expires_at(field("expires_in"), &access_token, now),
        token_type: text_field("token_type"),
        refresh_token: text_field("refresh_token"),
        scope: text_field("scope"),
        access_token,
    })
}

/// When a token expires (`computeExpiresAt`): `expires_in` seconds from `now` - a number,
/// or a numeric string as Azure AD v1 sends it - else the JWT's `exp` claim, else unknown.
pub fn compute_expires_at(
    expires_in: Option<&Value>,
    access_token: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let seconds = match expires_in {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    if let Some(seconds) = seconds.filter(|seconds| seconds.is_finite() && *seconds > 0.0) {
        let millis = (seconds * 1000.0).trunc();
        if millis < i64::MAX as f64 {
            if let Some(at) = now.checked_add_signed(chrono::Duration::milliseconds(millis as i64))
            {
                return Some(at);
            }
        }
    }
    jwt_expiry(access_token)
}

/// A JWT's `exp` claim, read without checking its signature (`getJwtExpiry`): it only says
/// when to ask again, of the endpoint that issued it.
pub fn jwt_expiry(token: &str) -> Option<DateTime<Utc>> {
    let parts: Vec<&str> = token.split('.').collect();
    let [_, payload, _] = parts.as_slice() else {
        return None;
    };
    if payload.is_empty() {
        return None;
    }
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    let exp = claims.as_object()?.get("exp")?.as_f64()?;
    if !exp.is_finite() || exp <= 0.0 {
        return None;
    }
    DateTime::from_timestamp_millis((exp * 1000.0).trunc() as i64)
}

/// How a token request leaves the process (`OAuth2TokenClient.transport`).
#[async_trait]
pub trait OAuth2TokenTransport: Send + Sync + fmt::Debug {
    /// Sends `request`, answering any status the endpoint answers with.
    ///
    /// # Errors
    ///
    /// Why no answer came, in words that finish "Could not reach the token endpoint: ".
    async fn send(
        &self,
        request: &OAuth2TokenHttpRequest,
    ) -> Result<OAuth2TokenHttpResponse, String>;
}

/// Asks the token endpoint for a token (`requestToken`).
///
/// # Errors
///
/// [`OAuth2TokenRequestError`], saying why no token came.
pub async fn request_token(
    transport: &dyn OAuth2TokenTransport,
    config: &OAuth2TokenRequestConfig,
    now: DateTime<Utc>,
    timeout: Duration,
) -> Result<OAuth2TokenResult, OAuth2TokenRequestError> {
    let request = build_token_request(config, timeout)?;
    let secrets = [
        config.client_secret.as_deref(),
        config.refresh_token.as_deref(),
    ];
    let response = transport.send(&request).await.map_err(|reason| {
        OAuth2TokenRequestError::new(redact_secrets(
            &format!("Could not reach the token endpoint: {reason}"),
            &secrets,
        ))
    })?;
    parse_token_response(
        &response,
        config
            .grant_type
            .as_deref()
            .and_then(OAuth2GrantType::parse),
        now,
        &secrets,
    )
}

pub use ou_http_kit::outbound_user_agent;

/// The production transport (`sendThroughEgressGuard`): the token URL checked against
/// `policy` and its addresses pinned, through the outbound proxy the environment names as
/// every other request of the server goes, no redirect followed, an answer of at most
/// [`OAUTH2_TOKEN_RESPONSE_MAX_BYTES`], with OneUptime's `User-Agent` where the request
/// names none.
#[derive(Debug, Clone)]
pub struct PinnedTokenTransport {
    policy: SsrfPolicy,
    user_agent: String,
}

impl PinnedTokenTransport {
    /// A transport that sends where `policy` lets it, saying it is `user_agent`
    /// ([`outbound_user_agent`]).
    pub fn new(policy: SsrfPolicy, user_agent: impl Into<String>) -> Self {
        Self {
            policy,
            user_agent: user_agent.into(),
        }
    }

    async fn resolve(&self, url: &Url) -> Result<Vec<IpAddr>, String> {
        let host = url
            .host_str()
            .ok_or_else(|| "the Token URL names no host.".to_string())?;
        let port = url.port_or_known_default().unwrap_or(443);
        let server = (host, port);
        let addresses =
            allowed_server_addresses(TOKEN_URL_LABEL, server, &self.policy, &TokioDnsLookup)
                .await?;
        // The request refuses a name without a dot where private addresses are blocked, wherever
        // the name is: said here as of any name that is not to be told about.
        self.policy
            .validate_url_and_ips(url.as_str(), &addresses)
            .map_err(|_| format!("{TOKEN_URL_LABEL} host {host} could not be reached."))?;
        Ok(addresses)
    }
}

#[async_trait]
impl OAuth2TokenTransport for PinnedTokenTransport {
    async fn send(
        &self,
        request: &OAuth2TokenHttpRequest,
    ) -> Result<OAuth2TokenHttpResponse, String> {
        let url = Url::parse(&request.url)
            .map_err(|error| format!("the Token URL is not a URL ({error})."))?;
        let addresses = self.resolve(&url).await?;
        let mut headers = HeaderMap::new();
        for (name, value) in &request.headers {
            // A blank User-Agent is dropped rather than sent beside OneUptime's.
            if name.eq_ignore_ascii_case("user-agent") && value.trim().is_empty() {
                continue;
            }
            let (Ok(name), Ok(value)) = (
                HeaderName::from_bytes(name.as_bytes()),
                HeaderValue::from_str(value),
            ) else {
                return Err(format!("the request's {name} header cannot be sent."));
            };
            headers.insert(name, value);
        }
        if !headers.contains_key(http::header::USER_AGENT) {
            if let Ok(user_agent) = HeaderValue::from_str(&self.user_agent) {
                headers.insert(http::header::USER_AGENT, user_agent);
            }
        }
        let retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(1),
            request_timeout: request.timeout,
            max_response_bytes: OAUTH2_TOKEN_RESPONSE_MAX_BYTES,
        };
        let seconds = request.timeout.as_secs_f64().round();
        let not_in_time = || format!("it did not answer within {seconds} seconds.");
        let sent = PinnedRequest {
            method: Method::POST,
            url: url.as_str(),
            resolved_ips: addresses,
            headers,
            body: Some(Bytes::from(request.form())),
            certificate_check: CertificateCheck::of_process(),
            tls_options: TlsOptions::default(),
        };
        let asked_at = tokio::time::Instant::now();
        let sent = tokio::time::timeout(request.timeout, sent.send(&self.policy, &retry));
        let sent = sent.await.map_err(|_| not_in_time())?;
        let answered = sent.map_err(|error| match asked_at.elapsed() < request.timeout {
            true => not_sent(&error, &url).unwrap_or_else(|| describe_failure(&error)),
            false => not_in_time(),
        })?;
        Ok(OAuth2TokenHttpResponse {
            status: answered.status.as_u16(),
            body_text: String::from_utf8_lossy(&answered.body).into_owned(),
            headers: answered
                .headers
                .iter()
                .filter_map(|(name, value)| {
                    Some((
                        name.as_str().to_ascii_lowercase(),
                        value.to_str().ok()?.to_string(),
                    ))
                })
                .collect(),
        })
    }
}

/// Why the token endpoint gave no answer (`describeTransportError`).
fn describe_failure(error: &PinnedRequestError) -> String {
    match failure_code(error) {
        ANSWER_TOO_LARGE => "its response was larger than a token response can be.".to_string(),
        "ECONNREFUSED" => "Connection Refused.".to_string(),
        "ECONNRESET" => "Connection Reset.".to_string(),
        "CERT_HAS_EXPIRED" => "SSL Certificate Expired.".to_string(),
        "DEPTH_ZERO_SELF_SIGNED_CERT" | "SELF_SIGNED_CERT_IN_CHAIN" => {
            "Self Signed Certificate.".to_string()
        }
        "" => "the request to it failed.".to_string(),
        code => format!("the request to it failed ({code})."),
    }
}

/// Whether a cached token will do (`isOAuth2AccessTokenUsable`): more than a minute of it
/// left; where the provider gave no expiry, fetched at or after
/// `accept_refreshed_at_or_after`.
pub fn is_access_token_usable(
    expires_at: Option<DateTime<Utc>>,
    last_refreshed_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
    accept_refreshed_at_or_after: Option<DateTime<Utc>>,
) -> bool {
    if let Some(expires_at) = expires_at {
        return expires_at - now > chrono::Duration::seconds(OAUTH2_TOKEN_REFRESH_SKEW_SECS);
    }
    match (accept_refreshed_at_or_after, last_refreshed_at) {
        (Some(accept), Some(refreshed_at)) => refreshed_at >= accept,
        _ => false,
    }
}

/// `normalizeOAuth2AdditionalParameters`: the names (trimmed, none reserved) and values
/// (text, numbers and true/false, as text) of a stored set.
fn normalize_additional_parameters(stored: Option<&Value>) -> BTreeMap<String, String> {
    let Some(Value::Object(fields)) = stored else {
        return BTreeMap::new();
    };
    fields
        .iter()
        .filter_map(|(name, value)| {
            let name = name.trim();
            if name.is_empty() || RESERVED_PARAMETERS.contains(&name.to_lowercase().as_str()) {
                return None;
            }
            let value = match value {
                Value::String(text) => text.clone(),
                Value::Number(number) => number.to_string(),
                Value::Bool(flag) => flag.to_string(),
                _ => return None,
            };
            Some((name.to_string(), value))
        })
        .collect()
}

fn text(row: &PgRow, column: &str) -> Option<String> {
    match row.get(column) {
        Some(Value::String(text)) => Some(text.clone()),
        // A URL column as the model writes it.
        Some(Value::Object(typed)) => typed
            .get("value")
            .and_then(Value::as_str)
            .map(str::to_string),
        _ => None,
    }
}

fn time(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    text(row, column)
        .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
        .map(|at| at.with_timezone(&Utc))
}

fn iso(at: DateTime<Utc>) -> Value {
    Value::String(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// What a token is fetched with, from a variable's row (`getTokenRequestConfig`).
fn token_request_config(row: &PgRow) -> OAuth2TokenRequestConfig {
    let non_empty = |column: &str| text(row, column).filter(|value| !value.is_empty());
    OAuth2TokenRequestConfig {
        grant_type: text(row, "oauthGrantType"),
        token_url: text(row, "oauthTokenUrl").unwrap_or_default(),
        client_id: text(row, "oauthClientId").unwrap_or_default(),
        client_secret: non_empty("oauthClientSecret"),
        refresh_token: non_empty("oauthRefreshToken"),
        scope: non_empty("oauthScope"),
        additional_parameters: normalize_additional_parameters(
            row.get("oauthAdditionalParameters"),
        ),
        client_authentication: OAuth2ClientAuthentication::parse(
            text(row, "oauthClientAuthenticationMethod").as_deref(),
        ),
    }
}

/// Hands out an OAuth 2.0 variable's access token, fetching one only when the one it holds
/// will not do (`WorkflowVariableOAuthToken`): the [`OAuth2TokenRefresher`] a production
/// engine runs with. See the module.
pub struct PgOAuth2TokenRefresher {
    service: Arc<PgService>,
    transport: Arc<dyn OAuth2TokenTransport>,
    locks: Semaphore,
}

impl fmt::Debug for PgOAuth2TokenRefresher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgOAuth2TokenRefresher")
            .field("transport", &self.transport)
            .field("locks", &self.locks)
            .finish_non_exhaustive()
    }
}

impl PgOAuth2TokenRefresher {
    /// Reads and writes the variables through `service`, sends token requests through
    /// `transport`, and holds each variable's lock in `locks` while it fetches.
    pub fn new(
        service: Arc<PgService>,
        transport: Arc<dyn OAuth2TokenTransport>,
        locks: Semaphore,
    ) -> Self {
        Self {
            service,
            transport,
            locks,
        }
    }

    /// The access token of the variable `variable_id` (`getAccessToken`): the one it holds
    /// where that will do and `force_refresh` is not asked - another run may have fetched it
    /// at or after `accept_refreshed_at_or_after` - else a new one, stored on it.
    ///
    /// # Errors
    ///
    /// [`WorkflowError::BadData`] for a variable there is not, one that is no OAuth 2.0
    /// variable, or a refresh that failed (why, as the variable now says);
    /// [`WorkflowError::Internal`] when the variable cannot be read or written.
    pub async fn access_token(
        &self,
        variable_id: &str,
        force_refresh: bool,
        accept_refreshed_at_or_after: Option<DateTime<Utc>>,
        timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        let Ok(id) = Uuid::parse_str(variable_id.trim()) else {
            return Err(WorkflowError::BadData(
                "Workflow variable not found.".to_string(),
            ));
        };
        let request = LockRequest {
            lock_timeout: Some(LOCK_TIMEOUT),
            acquire_timeout: Some(LOCK_TIMEOUT),
            retry_interval: Some(LOCK_RETRY_INTERVAL),
            ..LockRequest::new(WORKFLOW_VARIABLE_OAUTH_LOCK_NAMESPACE, id.to_string())
        };
        // Without the lock the refresh goes ahead: failing every run that uses the variable
        // would be worse than the rare double refresh.
        let held = match self.locks.lock(request).await {
            Ok(held) => Some(held),
            Err(error) => {
                tracing::warn!(
                    "Refreshing the OAuth token of workflow variable {id} without a lock: {error}"
                );
                None
            }
        };
        let token = self
            .access_token_locked(id, force_refresh, accept_refreshed_at_or_after, timeout)
            .await;
        if let Some(held) = held {
            if let Err(error) = self.locks.release(&held).await {
                tracing::warn!(
                    "Could not release the OAuth token lock for workflow variable {id}: {error}"
                );
            }
        }
        token
    }

    async fn access_token_locked(
        &self,
        id: Uuid,
        force_refresh: bool,
        accept_refreshed_at_or_after: Option<DateTime<Utc>>,
        timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        let table = find_table("WorkflowVariable").ok_or_else(|| {
            WorkflowError::Internal("WorkflowVariable is not in the schema".to_string())
        })?;
        let row = self
            .service
            .find_one_by_id(
                table,
                id,
                Some(&selection(&TOKEN_COLUMNS)),
                &InteractionProps::root(),
            )
            .await
            .map_err(|error| WorkflowError::Internal(error.to_string()))?
            .ok_or_else(|| WorkflowError::BadData("Workflow variable not found.".to_string()))?;
        if text(&row, "variableType").as_deref() != Some(OAUTH2_VARIABLE_TYPE) {
            return Err(WorkflowError::BadData(not_oauth2_message(&row)));
        }
        let held_token = text(&row, "oauthAccessToken").filter(|token| !token.is_empty());
        let expires_at = time(&row, "oauthAccessTokenExpiresAt");
        let refreshed_at = time(&row, "oauthLastRefreshedAt");
        if let Some(held_token) = held_token.filter(|_| !force_refresh) {
            if is_access_token_usable(
                expires_at,
                refreshed_at,
                Utc::now(),
                accept_refreshed_at_or_after,
            ) {
                return Ok(OAuth2TokenUpdate {
                    access_token: held_token,
                    expires_at,
                    refreshed_at,
                    did_refresh: false,
                });
            }
        }
        self.refresh(table, id, &row, timeout).await
    }

    async fn refresh(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        id: Uuid,
        row: &PgRow,
        timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        let config = token_request_config(row);
        let result =
            match request_token(self.transport.as_ref(), &config, Utc::now(), timeout).await {
                Ok(result) => result,
                Err(failure) => {
                    self.record_failure(table, id, &failure.message).await;
                    return Err(WorkflowError::BadData(failure.message));
                }
            };
        let refreshed_at = Utc::now();
        let mut data = PgRow::new();
        data.insert(
            "oauthAccessToken".to_string(),
            Value::String(result.access_token.clone()),
        );
        data.insert(
            "oauthAccessTokenExpiresAt".to_string(),
            result.expires_at.map_or(Value::Null, iso),
        );
        data.insert("oauthLastRefreshedAt".to_string(), iso(refreshed_at));
        data.insert("oauthLastRefreshError".to_string(), Value::Null);
        data.insert("oauthLastRefreshErrorAt".to_string(), Value::Null);
        // Only a new refresh token replaces the one kept: a provider may keep the old one
        // valid and say nothing (RFC 6749 section 6).
        if let Some(rotated) = result
            .refresh_token
            .as_ref()
            .filter(|rotated| Some(rotated.as_str()) != config.refresh_token.as_deref())
        {
            data.insert(
                "oauthRefreshToken".to_string(),
                Value::String(rotated.clone()),
            );
        }
        self.service
            .update_one_by_id(table, id, data, None, &oneuptime_writes())
            .await
            .map_err(|error| WorkflowError::Internal(error.to_string()))?;
        Ok(OAuth2TokenUpdate {
            access_token: result.access_token,
            expires_at: result.expires_at,
            refreshed_at: Some(refreshed_at),
            did_refresh: true,
        })
    }

    /// Writes why a refresh failed on the variable (`recordFailure`), as best it can: the
    /// caller fails with the real reason either way.
    async fn record_failure(
        &self,
        table: &'static ou_schema_ir::PgTableDescriptor,
        id: Uuid,
        message: &str,
    ) {
        let mut data = PgRow::new();
        let kept: String = message.chars().take(MAX_REFRESH_ERROR_LENGTH).collect();
        data.insert("oauthLastRefreshError".to_string(), Value::String(kept));
        data.insert("oauthLastRefreshErrorAt".to_string(), iso(Utc::now()));
        if let Err(error) = self
            .service
            .update_one_by_id(table, id, data, None, &oneuptime_writes())
            .await
        {
            tracing::error!(
                "Could not record the OAuth token refresh failure for workflow variable {id}: {error}"
            );
        }
    }
}

/// OneUptime writing the columns nobody may write through the API, without the hooks, which
/// would read a change to the OAuth settings as a reason to throw the new token away; the
/// token and a rotated refresh token are still stored encrypted.
fn oneuptime_writes() -> InteractionProps {
    InteractionProps {
        ignore_hooks: true,
        ..InteractionProps::root()
    }
}

#[async_trait]
impl OAuth2TokenRefresher for PgOAuth2TokenRefresher {
    async fn refresh_token(
        &self,
        variable: &WorkflowVariable,
        accept_token_refreshed_at_or_after: DateTime<Utc>,
        timeout: Duration,
    ) -> Result<OAuth2TokenUpdate, WorkflowError> {
        self.access_token(
            &variable.id,
            false,
            Some(accept_token_refreshed_at_or_after),
            timeout,
        )
        .await
    }

    async fn refresh_now(
        &self,
        variable_id: Uuid,
        props: &InteractionProps,
    ) -> Result<OAuth2TokenUpdate, RefreshNowRefusal> {
        let table = find_table("WorkflowVariable").ok_or_else(|| {
            RefreshNowRefusal::Refused(DbError::Database(
                "WorkflowVariable is not in the schema".to_string(),
            ))
        })?;
        let not_found =
            || RefreshNowRefusal::Refused(DbError::BadData(VARIABLE_NOT_FOUND_MESSAGE.to_string()));
        // Read with the caller's own permissions first: another project's variable, or one
        // they may not read, is answered as a variable there is not.
        let variable = self
            .service
            .find_one_by_id(
                table,
                variable_id,
                Some(&selection(&["_id", "name", "variableType"])),
                props,
            )
            .await
            .map_err(RefreshNowRefusal::Refused)?
            .ok_or_else(not_found)?;
        // Then as one they may edit, since a refresh writes to it.
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(variable_id.to_string()));
        let mut update = UpdateBy::new(query, PgRow::new(), props.clone());
        let editable = self
            .service
            .find_rows_and_hold_update_to_them(
                table,
                &mut update,
                &selection(&["_id", "projectId", "workflowId"]),
            )
            .await
            .map_err(RefreshNowRefusal::Refused)?;
        if editable.is_empty() {
            return Err(not_found());
        }
        let row_project_id = editable[0].get("projectId").and_then(relation_id::read);
        if let Some(workflow_id) = editable[0]
            .get("workflowId")
            .and_then(relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
        {
            let workflow_table = find_table("Workflow").ok_or_else(|| {
                RefreshNowRefusal::Refused(DbError::Database(
                    "Workflow is not in the schema".to_string(),
                ))
            })?;
            if let Some(workflow) = self
                .service
                .find_one_by_id(
                    workflow_table,
                    workflow_id,
                    Some(&selection(&[
                        "_id",
                        "projectId",
                        "runAs",
                        "runAsCustomRoleId",
                    ])),
                    &InteractionProps::root(),
                )
                .await
                .map_err(RefreshNowRefusal::Refused)?
            {
                let project_id = workflow
                    .get("projectId")
                    .and_then(relation_id::read)
                    .or_else(|| row_project_id.clone())
                    .unwrap_or_default();
                if run_as::read_run_as(workflow.get("runAs")) == Some(RunAsKind::Default) {
                    if !run_as::holds_unblocked_project_wide(
                        props,
                        &project_id,
                        &hooks::GLOBAL_UPDATE_PERMISSIONS,
                    ) {
                        return Err(RefreshNowRefusal::Refused(DbError::NotAuthorized(
                            run_as::DEFAULT_CHANGE_REFUSED_MESSAGE.to_string(),
                        )));
                    }
                } else {
                    let role_id = workflow
                        .get("runAsCustomRoleId")
                        .and_then(relation_id::read);
                    run_as::assert_may_act(
                        &self.service,
                        workflow.get("runAs"),
                        role_id.as_deref(),
                        &project_id,
                        props,
                        RunAsAction::ChangeVariable,
                    )
                    .await
                    .map_err(RefreshNowRefusal::Refused)?;
                }
            }
        } else {
            hooks::assert_may_write_global_variables(
                None,
                row_project_id.as_deref(),
                props,
                &hooks::GLOBAL_UPDATE_PERMISSIONS,
            )
            .map_err(RefreshNowRefusal::Refused)?;
        }
        if text(&variable, "variableType").as_deref() != Some(OAUTH2_VARIABLE_TYPE) {
            return Err(RefreshNowRefusal::Refused(DbError::BadData(
                not_oauth2_message(&variable),
            )));
        }
        self.access_token(
            &variable_id.to_string(),
            true,
            None,
            OAUTH2_TOKEN_REQUEST_TIMEOUT,
        )
        .await
        .map_err(|error| {
            RefreshNowRefusal::NotRefreshed(match error {
                // Node answers a failure that is none of its exceptions so.
                WorkflowError::Internal(_) => WorkflowError::BadData(
                    "Could not refresh the access token. Try again in a few minutes.".to_string(),
                ),
                refused => refused,
            })
        })
    }

    fn asks_identity_providers(&self) -> bool {
        true
    }
}

/// What "Refresh now" answers for a variable there is not, or one the caller may not
/// refresh (`WorkflowVariableAPI`'s `NOT_FOUND_MESSAGE`).
pub const VARIABLE_NOT_FOUND_MESSAGE: &str =
    "Workflow variable not found, or you do not have access to it.";

/// `columns`, as a read selects them.
fn selection(columns: &[&str]) -> Map<String, Value> {
    columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect()
}

/// The refusal of a variable that is no OAuth 2.0 variable, named as it is.
fn not_oauth2_message(variable: &PgRow) -> String {
    let name = text(variable, "name")
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "This variable".to_string());
    format!("\"{name}\" is not an OAuth 2.0 variable, so it has no access token to refresh.")
}
