//! The authorization endpoint's front channel (`AuthorizationEndpoint.ts`,
//! `AuthorizationRequest.ts`): a checked authorization request, the signed ticket it rides
//! through the browser in (`McpOAuthSignedToken.ts`, `McpOAuthTicket.ts`), and where each outcome
//! sends the browser.
//!
//! Every outcome of an authorization request is a redirect, to one of three places: the consent
//! page with the ticket, when the request is good; the consent page with an error code, when it is
//! not; or the client's redirect URI with an OAuth error, when the client is verified, something
//! else is wrong, and that address is on the machine the browser runs on. Anybody may register a
//! client, so a verified one is no reason to send a person who agreed to nothing to another site:
//! a link to OneUptime would be a link to anywhere (RFC 9700 section 4.11.2).

use crate::oauth::{
    is_loopback_redirect_uri, McpOAuthConfig, McpOAuthScope, OAuthError, AUTH_REQUEST_TTL_SECS,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use hmac::{Hmac, Mac};
use serde_json::{Map, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use url::Url;

/// The longest ticket the server issues and the consent page accepts
/// (`MCP_OAUTH_TICKET_MAX_LENGTH`): what fits in a cookie across a sign-in.
pub const MCP_OAUTH_TICKET_MAX_LENGTH: usize = 3500;

/// The label the ticket's signing key is derived under (`TICKET_PURPOSE.keyDerivationLabel`).
/// Changing it invalidates every outstanding ticket.
pub const AUTHORIZATION_REQUEST_KEY_LABEL: &str = "oneuptime:mcp:oauth:authorization-request:v1";

/// The signed token an authorization request travels in (`TICKET_PURPOSE`).
pub const AUTHORIZATION_REQUEST_TICKET: McpOAuthSignedToken =
    McpOAuthSignedToken::new(AUTHORIZATION_REQUEST_KEY_LABEL, MCP_OAUTH_TICKET_MAX_LENGTH);

/// How far in the future a token's issuance may be: slack for the clocks of the pods behind one
/// hostname (`MAX_ISSUED_AT_CLOCK_SKEW_IN_MS`).
const MAX_ISSUED_AT_CLOCK_SKEW_MS: i64 = 5 * 60 * 1000;

/// `Number.MAX_SAFE_INTEGER`.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// The length of a base64url HMAC-SHA256.
const SIGNATURE_LENGTH: usize = 43;

/// A signed, self-contained, short-lived token the authorization server passes to itself
/// (`McpOAuthSignedToken`): `v1.<base64url payload>.<base64url HMAC-SHA256>`.
///
/// Not a JWT, so no JWT reader takes one, and signed under a key derived from the token signing
/// key for its purpose alone, so a token made for one purpose verifies nowhere else. Not
/// encrypted: nothing secret goes in one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpOAuthSignedToken {
    key_derivation_label: &'static str,
    max_length: usize,
}

impl McpOAuthSignedToken {
    /// A purpose: the label its key is derived under, and the longest token it takes.
    pub const fn new(key_derivation_label: &'static str, max_length: usize) -> Self {
        Self {
            key_derivation_label,
            max_length,
        }
    }

    /// The token carrying `claims` - a JSON object, written as it is to be signed - for
    /// `expires_in_secs` from `now`, or `None` when it would not verify: past the purpose's
    /// length cap. Round-tripped through [`verify`](Self::verify), so no token is handed out
    /// that would then be refused (`sign`).
    pub fn sign(
        &self,
        signing_key: &str,
        claims: &str,
        expires_in_secs: i64,
        now: DateTime<Utc>,
    ) -> Option<String> {
        let issued_at_ms = now.timestamp_millis();
        let expires_at_ms = issued_at_ms + expires_in_secs * 1000;
        // `JSON.stringify({ v: 1, c, i, x })`, in its order.
        let payload =
            format!("{{\"v\":1,\"c\":{claims},\"i\":{issued_at_ms},\"x\":{expires_at_ms}}}");
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload);
        let signature = self.signature(signing_key, &payload_b64);
        let token = format!("v1.{payload_b64}.{signature}");
        self.verify(signing_key, &token, now).map(|_| token)
    }

    /// The claims of a valid, current token of this purpose, or `None` for anything else - never
    /// an error (`verify`). The length and shape are checked before any cryptography runs.
    pub fn verify(
        &self,
        signing_key: &str,
        token: &str,
        now: DateTime<Utc>,
    ) -> Option<Map<String, Value>> {
        // The shape admits only ASCII, so a length in bytes is the one JavaScript counts.
        if token.len() > self.max_length {
            return None;
        }
        let (payload_b64, supplied) = token.strip_prefix("v1.")?.split_once('.')?;
        if payload_b64.is_empty()
            || !is_base64url(payload_b64)
            || supplied.len() != SIGNATURE_LENGTH
            || !is_base64url(supplied)
        {
            return None;
        }
        let expected = self.signature(signing_key, payload_b64);
        if !bool::from(supplied.as_bytes().ct_eq(expected.as_bytes())) {
            return None;
        }
        let payload = URL_SAFE_NO_PAD.decode(payload_b64).ok()?;
        let envelope: Map<String, Value> = serde_json::from_slice(&payload).ok()?;
        let claims = envelope.get("c")?.as_object()?;
        let issued_at_ms = envelope.get("i").and_then(safe_integer)?;
        let expires_at_ms = envelope.get("x").and_then(safe_integer)?;
        let now_ms = now.timestamp_millis();
        let current =
            issued_at_ms <= now_ms + MAX_ISSUED_AT_CLOCK_SKEW_MS && now_ms < expires_at_ms;
        let version = envelope.get("v").and_then(Value::as_f64);
        (version == Some(1.0) && current).then(|| claims.clone())
    }

    /// `HMAC-SHA256("v1." + payload)` under the purpose's own key, derived per call so a swapped
    /// signing key is never stale (`signature`). HMAC takes a key of any length, so the key is
    /// always accepted; were it not, the empty signature would match no token.
    fn signature(&self, signing_key: &str, payload_b64: &str) -> String {
        let key = ou_crypto::derive_purpose_key(signing_key, self.key_derivation_label);
        Hmac::<Sha256>::new_from_slice(&key)
            .map(|mut mac| {
                mac.update(b"v1.");
                mac.update(payload_b64.as_bytes());
                URL_SAFE_NO_PAD.encode(mac.finalize().into_bytes())
            })
            .unwrap_or_default()
    }
}

fn is_base64url(value: &str) -> bool {
    value
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A number `Number.isSafeInteger` takes, as a whole number.
fn safe_integer(value: &Value) -> Option<i64> {
    let number = value.as_f64()?;
    (number.trunc() == number && number.abs() <= MAX_SAFE_INTEGER).then_some(number as i64)
}

/// A JSON object of `members`, written in their order, as `JSON.stringify` writes one built in
/// that order.
fn json_object(members: &[(&str, Value)]) -> String {
    let members: Vec<String> = members
        .iter()
        .map(|(name, value)| format!("{}:{value}", Value::from(*name)))
        .collect();
    format!("{{{}}}", members.join(","))
}

/// How a client is known (`McpOAuthClientKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpOAuthClientKind {
    /// It registered here (Dynamic Client Registration).
    Registered,
    /// It is named by the URL of its metadata document.
    MetadataDocument,
}

impl McpOAuthClientKind {
    /// The kind as a ticket names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Registered => "registered",
            Self::MetadataDocument => "metadata-document",
        }
    }

    fn parse(value: &str) -> Option<Self> {
        match value {
            "registered" => Some(Self::Registered),
            "metadata-document" => Some(Self::MetadataDocument),
            _ => None,
        }
    }
}

/// An authorization request that has been checked (`McpOAuthAuthorizationRequest`): what the
/// approval acts on, exactly as it was validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpOAuthAuthorizationRequest {
    /// The client's id.
    pub client_id: String,
    /// How the client is known.
    pub client_kind: McpOAuthClientKind,
    /// The client's name, as it gave it.
    pub client_name: String,
    /// The client's home page, when it gave one.
    pub client_uri: Option<String>,
    /// Where the answer goes: one of the client's redirect URIs.
    pub redirect_uri: String,
    /// The PKCE S256 challenge.
    pub code_challenge: String,
    /// The client's `state`, echoed back untouched.
    pub state: Option<String>,
    /// What the client asked for, normalized (write spelled out as read and write).
    pub scopes: Vec<McpOAuthScope>,
    /// The MCP server the tokens are for.
    pub resource: String,
}

impl McpOAuthAuthorizationRequest {
    /// The signed ticket describing this request for ten minutes from `now`
    /// (`AuthorizationRequest.toTicket`), or `None` when it is too large to carry.
    pub fn to_ticket(&self, signing_key: &str, now: DateTime<Utc>) -> Option<String> {
        let text = |value: &str| Value::from(value);
        let mut claims = vec![
            ("ci", text(&self.client_id)),
            ("ck", text(self.client_kind.as_str())),
            ("cn", text(&self.client_name)),
        ];
        let client_uri = self.client_uri.as_deref().filter(|uri| !uri.is_empty());
        claims.extend(client_uri.map(|uri| ("cu", text(uri))));
        claims.push(("ru", text(&self.redirect_uri)));
        claims.push(("cc", text(&self.code_challenge)));
        claims.extend(self.state.as_deref().map(|state| ("st", text(state))));
        claims.push(("sc", text(&McpOAuthScope::format_list(&self.scopes))));
        claims.push(("rs", text(&self.resource)));
        AUTHORIZATION_REQUEST_TICKET.sign(
            signing_key,
            &json_object(&claims),
            AUTH_REQUEST_TTL_SECS,
            now,
        )
    }

    /// The request a ticket describes, or `None` (`AuthorizationRequest.fromTicket`).
    pub fn from_ticket(ticket: &str, signing_key: &str, now: DateTime<Utc>) -> Option<Self> {
        let claims = AUTHORIZATION_REQUEST_TICKET.verify(signing_key, ticket, now)?;
        let text = |name: &str| claims.get(name).and_then(Value::as_str).map(str::to_string);
        let state = match claims.get("st") {
            None => None,
            Some(Value::String(state)) => Some(state.clone()),
            Some(_) => return None,
        };
        let client_kind = text("ck").as_deref().and_then(McpOAuthClientKind::parse)?;
        Some(Self {
            client_id: text("ci").filter(|id| !id.is_empty())?,
            client_kind,
            client_name: text("cn")?,
            client_uri: text("cu").filter(|uri| !uri.is_empty()),
            redirect_uri: text("ru").filter(|uri| !uri.is_empty())?,
            code_challenge: text("cc")?,
            state,
            scopes: McpOAuthScope::parse_list(&text("sc")?).0,
            resource: text("rs")?,
        })
    }
}

/// Why an authorization request could not even be started (`AuthorizationDisplayErrorCode`).
/// Shown to a person, and passed to the consent page as a code only: the page words each one
/// itself, so nothing a link's author writes is ever shown as if OneUptime had said it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationDisplayErrorCode {
    /// OAuth is turned off on this instance.
    OAuthDisabled,
    /// No `client_id`.
    MissingClientId,
    /// No such client.
    UnknownClient,
    /// The client's metadata document could not be read right now.
    ClientMetadataUnavailable,
    /// The client's metadata document is not valid.
    ClientMetadataInvalid,
    /// No `redirect_uri`.
    MissingRedirectUri,
    /// The `redirect_uri` is not one the client registered.
    RedirectUriMismatch,
    /// Something else in the request is wrong, and its client is on another site.
    InvalidRequest,
    /// The request is too large to carry to the consent page.
    RequestTooLarge,
    /// Something went wrong on our side.
    ServerError,
}

impl AuthorizationDisplayErrorCode {
    /// The code the consent page reads.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OAuthDisabled => "oauth_disabled",
            Self::MissingClientId => "missing_client_id",
            Self::UnknownClient => "unknown_client",
            Self::ClientMetadataUnavailable => "client_metadata_unavailable",
            Self::ClientMetadataInvalid => "client_metadata_invalid",
            Self::MissingRedirectUri => "missing_redirect_uri",
            Self::RedirectUriMismatch => "redirect_uri_mismatch",
            Self::InvalidRequest => "invalid_request",
            Self::RequestTooLarge => "request_too_large",
            Self::ServerError => "server_error",
        }
    }
}

/// Why an authorization request was not passed on to the consent page, in the two stages the
/// protocol requires: until the client and its redirect URI are verified there is nowhere safe
/// to send an error, so the person is shown it; after, a client on their own machine is told.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AuthorizationRefusal {
    /// Stage one: shown on the consent page (`AuthorizationDisplayError`).
    Display(AuthorizationDisplayErrorCode),
    /// Stage two: sent to the client's verified redirect URI (`McpOAuthError`) where that is on
    /// the machine the browser runs on, and shown to the person where it is not.
    Client {
        /// The verified redirect URI.
        redirect_uri: String,
        /// The request's `state`, when it had a usable one, so the client can tell which of its
        /// flows failed.
        state: Option<String>,
        /// What is wrong.
        error: OAuthError,
    },
}

/// `redirect_uri` with each parameter given a value set on it, the query it had kept
/// (`RedirectUri.withParameters`), or `None` when it is no URL (where `new URL` throws).
///
/// Set as `URLSearchParams.set` sets: a parameter already there takes the new value in its first
/// place and loses its repeats, and the whole query is written again as a form writes it.
pub fn with_parameters(redirect_uri: &str, parameters: &[(&str, Option<&str>)]) -> Option<String> {
    let mut url = Url::parse(redirect_uri).ok()?;
    let mut pairs: Vec<(String, String)> = url.query_pairs().into_owned().collect();
    for (name, value) in parameters {
        let Some(value) = value else {
            continue;
        };
        match pairs.iter().position(|(existing, _)| existing == name) {
            Some(first) => {
                let mut index = 0;
                pairs.retain(|(existing, _)| {
                    let keep = index <= first || existing != name;
                    index += 1;
                    keep
                });
                pairs[first].1 = (*value).to_string();
            }
            None => pairs.push(((*name).to_string(), (*value).to_string())),
        }
    }
    url.query_pairs_mut().clear().extend_pairs(&pairs);
    Some(url.to_string())
}

/// What `URL.host` reads: the host, and the port when one other than the scheme's own is given.
pub(crate) fn url_host(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    }
}

/// Where the consent page says the browser will be sent (`RedirectUri.getDisplayTarget`): the
/// host for a web address, the scheme for an app, and the value itself when it is no URL.
pub fn redirect_display_target(redirect_uri: &str) -> String {
    let Ok(url) = Url::parse(redirect_uri) else {
        return redirect_uri.to_string();
    };
    let host = url_host(&url);
    if matches!(url.scheme(), "http" | "https") {
        return host;
    }
    let target = format!("{}://{host}", url.scheme());
    target.strip_suffix("//").unwrap_or(&target).to_string()
}

/// Where the browser is sent for an authorization request that checked out as `checked`
/// (`AuthorizationEndpoint.handle`): the address to redirect to, or the OAuth error its wrapper
/// answers (`OAuthHttp.handle`) when not even that address can be written - a consent page
/// address that does not parse, which only a misconfigured host makes.
pub fn authorization_location(
    config: &McpOAuthConfig,
    checked: Result<McpOAuthAuthorizationRequest, AuthorizationRefusal>,
    now: DateTime<Utc>,
) -> Result<String, OAuthError> {
    let unwritable =
        || crate::oauth::server_error("the address to send the browser to could not be written");
    let display = |code: AuthorizationDisplayErrorCode| {
        with_parameters(
            &config.consent_page_url(),
            &[("error", Some(code.as_str()))],
        )
        .ok_or_else(unwritable)
    };
    let client_error = |redirect_uri: &str, state: Option<&str>, error: &OAuthError| {
        if !is_loopback_redirect_uri(redirect_uri) {
            tracing::info!(
                error = error.code,
                reason = %error.description,
                "MCP OAuth: an authorization request was not valid, and its person was told."
            );
            return display(AuthorizationDisplayErrorCode::InvalidRequest);
        }
        error_redirect(config, redirect_uri, state, error.code, &error.description)
            .ok_or_else(unwritable)
    };
    match checked {
        Err(AuthorizationRefusal::Display(code)) => display(code),
        Err(AuthorizationRefusal::Client {
            redirect_uri,
            state,
            error,
        }) => client_error(&redirect_uri, state.as_deref(), &error),
        Ok(request) => {
            let Some(ticket) = request.to_ticket(&config.token_signing_key, now) else {
                return display(AuthorizationDisplayErrorCode::RequestTooLarge);
            };
            let consent_page =
                with_parameters(&config.consent_page_url(), &[("request", Some(&ticket))]);
            // Failing to write that address is a fault of ours, and the client is now known to
            // be good, so it is the one told.
            consent_page.map_or_else(
                || {
                    client_error(
                        &request.redirect_uri,
                        request.state.as_deref(),
                        &unwritable(),
                    )
                },
                Ok,
            )
        }
    }
}

/// Where the browser goes when a verified request is refused or the member denies it
/// (`AuthorizationRequest.buildErrorRedirect`): the redirect URI with `error`,
/// `error_description`, `state` and `iss`.
pub fn error_redirect(
    config: &McpOAuthConfig,
    redirect_uri: &str,
    state: Option<&str>,
    error: &str,
    description: &str,
) -> Option<String> {
    let issuer = config.issuer();
    with_parameters(
        redirect_uri,
        &[
            ("error", Some(error)),
            ("error_description", Some(description)),
            ("state", state),
            ("iss", Some(&issuer)),
        ],
    )
}

/// Where the browser goes when the member approves (`AuthorizationRequest.buildSuccessRedirect`):
/// the redirect URI with the code, `state` and `iss`, which names this authorization server
/// (RFC 9207) so a client talking to several can tell which one answered.
pub fn success_redirect(
    config: &McpOAuthConfig,
    request: &McpOAuthAuthorizationRequest,
    code: &str,
) -> Option<String> {
    let issuer = config.issuer();
    with_parameters(
        &request.redirect_uri,
        &[
            ("code", Some(code)),
            ("state", request.state.as_deref()),
            ("iss", Some(&issuer)),
        ],
    )
}
