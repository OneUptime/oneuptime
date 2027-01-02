//! Core OAuth 2.1 server engine (DCR, Authorize, Consent, Token, Revoke) and store traits.

use async_trait::async_trait;
use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::engine::DecodePaddingMode;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http::StatusCode;
use ou_base_api::SsoEvidence;
#[cfg(any(test, feature = "testkit"))]
use ou_security::verify_mcp_delegation_token;
use ou_security::{sign_mcp_delegation_token, McpDelegationClaims};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
#[cfg(any(test, feature = "testkit"))]
use std::collections::HashMap;
use std::sync::Arc;
// Tokio's clock, so a test can let a cached metadata document's lifetime pass.
use uuid::Uuid;

use super::*;

// ============================================================================
// 8. Core OAuth 2.1 Server Engine (DCR, Authorize, Consent, Token, Revoke)
// ============================================================================

/// Response returned by `POST /mcp/oauth/register` (`RegistrationEndpoint.ts`): what was
/// registered, which is not always what was asked for.
#[derive(Clone, Serialize, Deserialize)]
pub struct RegisterClientResponse {
    /// Issued client ID (a UUID).
    pub client_id: String,
    /// When the client ID was issued, in Unix seconds.
    pub client_id_issued_at: i64,
    /// Client display name.
    pub client_name: String,
    /// Registered redirect URIs.
    pub redirect_uris: Vec<String>,
    /// Client auth method.
    pub token_endpoint_auth_method: ClientAuthMethod,
    /// The one flow this server offers: `authorization_code` and `refresh_token`.
    pub grant_types: Vec<String>,
    /// Always `["code"]`.
    pub response_types: Vec<String>,
    /// The client's home page, when it gave a usable one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_uri: Option<String>,
    /// Plaintext `oumcp_cs_*` client secret (returned ONCE for confidential clients).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
    /// `0` (the secret does not expire), sent alongside a secret as RFC 7591 requires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret_expires_at: Option<i64>,
}

impl std::fmt::Debug for RegisterClientResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisterClientResponse")
            .field("client_id", &self.client_id)
            .field("client_id_issued_at", &self.client_id_issued_at)
            .field("client_name", &self.client_name)
            .field("redirect_uris", &self.redirect_uris)
            .field(
                "token_endpoint_auth_method",
                &self.token_endpoint_auth_method,
            )
            .field("grant_types", &self.grant_types)
            .field("response_types", &self.response_types)
            .field("client_uri", &self.client_uri)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("client_secret_expires_at", &self.client_secret_expires_at)
            .finish()
    }
}

/// A request's parameters as Node's OAuth endpoints read them (`OAuthHttp.getParameters`): the
/// members of a JSON or form body, or of a query. A body that is no object - a JSON array, or
/// one no parser read - has none.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OAuthParameters(Map<String, Value>);

impl OAuthParameters {
    /// The parameters in a body or query as Node holds it (`req.body`, `req.query`).
    pub fn from_value(value: Value) -> Self {
        match value {
            Value::Object(members) => Self(members),
            _ => Self::default(),
        }
    }

    /// `OAuthHttp.getString` and `AuthorizationRequest.single`: a parameter sent once, as a
    /// string that is not empty. One sent twice - which a form makes an array - or as anything
    /// else is not sent, so "which of the two was used" is never a question.
    pub fn string(&self, name: &str) -> Option<String> {
        self.0
            .get(name)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    }

    /// A parameter as it was sent, for those whose other shapes are refused, not ignored.
    pub fn value(&self, name: &str) -> ParamValue {
        match self.0.get(name) {
            None => ParamValue::Absent,
            Some(Value::String(text)) => ParamValue::Text(text.clone()),
            Some(_) => ParamValue::NotText,
        }
    }
}

/// A parameter Node reads as it came rather than as one string or none (`readState`,
/// `readScopes`, `assertScopeNotWidened`): a value that is no string is refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ParamValue {
    /// Not sent.
    #[default]
    Absent,
    /// Sent once, as a string, which may be empty.
    Text(String),
    /// Sent as something else: twice or with brackets in a form, or as a JSON number, array,
    /// object or `null`.
    NotText,
}

/// Parameters for `GET|POST /mcp/oauth/authorize`. A parameter that is absent reads as empty,
/// and an empty one counts as not sent (`AuthorizationRequest.single`).
#[derive(Debug, Clone, Default)]
pub struct AuthorizeParams {
    /// Must be `"code"`.
    pub response_type: String,
    /// Registered or CIMD client ID.
    pub client_id: String,
    /// Redirect URI matching the client's registered list.
    pub redirect_uri: String,
    /// Mandatory PKCE S256 code challenge.
    pub code_challenge: String,
    /// Mandatory `"S256"` (`"plain"` rejected).
    pub code_challenge_method: String,
    /// Requested space-delimited scopes (default `"mcp:read"`).
    pub scope: ParamValue,
    /// Optional client CSRF `state`, kept even when empty.
    pub state: ParamValue,
    /// Optional RFC 8707 `resource` (must match canonical issuer when provided).
    pub resource: Option<String>,
}

impl AuthorizeParams {
    /// The authorization request in a query or form, read as `AuthorizationRequest` reads it.
    pub fn from_parameters(parameters: &OAuthParameters) -> Self {
        let single = |name: &str| parameters.string(name).unwrap_or_default();
        Self {
            response_type: single("response_type"),
            client_id: single("client_id"),
            redirect_uri: single("redirect_uri"),
            code_challenge: single("code_challenge"),
            code_challenge_method: single("code_challenge_method"),
            scope: parameters.value("scope"),
            state: parameters.value("state"),
            resource: parameters.string("resource"),
        }
    }
}

/// Parameters for `POST /mcp/oauth/token`. A parameter sent empty counts as not sent
/// (`OAuthHttp.getString`).
#[derive(Clone, Default)]
pub struct TokenEndpointParams {
    /// `"authorization_code"` or `"refresh_token"`.
    pub grant_type: String,
    /// Authorization code (`oumcp_ac_*`).
    pub code: Option<String>,
    /// Optional (OAuth 2.1); when sent, must be the `redirect_uri` the code was delivered to.
    pub redirect_uri: Option<String>,
    /// PKCE code verifier.
    pub code_verifier: Option<String>,
    /// Refresh token (`oumcp_rt_*`).
    pub refresh_token: Option<String>,
    /// Client ID (may also arrive via HTTP Basic auth).
    pub client_id: Option<String>,
    /// Client secret (may also arrive via HTTP Basic auth).
    pub client_secret: Option<String>,
    /// Optional RFC 8707 resource check.
    pub resource: Option<String>,
    /// Refresh only: the scopes wanted, which may narrow but never widen the grant's.
    pub scope: ParamValue,
}

impl std::fmt::Debug for TokenEndpointParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenEndpointParams")
            .field("grant_type", &self.grant_type)
            .field("code", &self.code.as_ref().map(|_| "[REDACTED]"))
            .field("redirect_uri", &self.redirect_uri)
            .field(
                "code_verifier",
                &self.code_verifier.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .field("resource", &self.resource)
            .field("scope", &self.scope)
            .finish()
    }
}

impl TokenEndpointParams {
    /// A token request's parameters, read as `TokenEndpoint` and `ClientAuthentication` read them.
    pub fn from_parameters(parameters: &OAuthParameters) -> Self {
        Self {
            grant_type: parameters.string("grant_type").unwrap_or_default(),
            code: parameters.string("code"),
            redirect_uri: parameters.string("redirect_uri"),
            code_verifier: parameters.string("code_verifier"),
            refresh_token: parameters.string("refresh_token"),
            client_id: parameters.string("client_id"),
            client_secret: parameters.string("client_secret"),
            resource: parameters.string("resource"),
            scope: parameters.value("scope"),
        }
    }
}

/// Parameters for `POST /mcp/oauth/revoke` (RFC 7009). `token_type_hint` is only a hint, and
/// both kinds of token are simply tried, so it is not read.
#[derive(Clone, Default)]
pub struct RevocationParams {
    /// The access or refresh token to revoke.
    pub token: Option<String>,
    /// Client ID (may also arrive via HTTP Basic auth).
    pub client_id: Option<String>,
    /// Client secret (may also arrive via HTTP Basic auth).
    pub client_secret: Option<String>,
}

impl std::fmt::Debug for RevocationParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RevocationParams")
            .field("token", &self.token.as_ref().map(|_| "[REDACTED]"))
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl RevocationParams {
    /// A revocation's parameters, read as `RevocationEndpoint` reads them.
    pub fn from_parameters(parameters: &OAuthParameters) -> Self {
        Self {
            token: parameters.string("token"),
            client_id: parameters.string("client_id"),
            client_secret: parameters.string("client_secret"),
        }
    }
}

/// Response returned by `POST /mcp/oauth/token`.
#[derive(Clone, Serialize, Deserialize)]
pub struct TokenEndpointResponse {
    /// Opaque access token (`oumcp_at_*`).
    pub access_token: String,
    /// Always `"Bearer"`.
    pub token_type: String,
    /// Access token lifetime in seconds (`3600`).
    pub expires_in: i64,
    /// Rotating refresh token (`oumcp_rt_*`).
    pub refresh_token: String,
    /// Canonical space-delimited granted scopes.
    pub scope: String,
}

impl std::fmt::Debug for TokenEndpointResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TokenEndpointResponse")
            .field("access_token", &"[REDACTED]")
            .field("token_type", &self.token_type)
            .field("expires_in", &self.expires_in)
            .field("refresh_token", &"[REDACTED]")
            .field("scope", &self.scope)
            .finish()
    }
}

/// Persisted OAuth 2.1 grant record (`"McpOAuthGrant"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthGrantRecord {
    /// Grant UUID (`_id`).
    pub grant_id: String,
    /// Client ID (`clientId` — registered client UUID or CIMD URL).
    pub client_id: String,
    /// Display name of the client (`name`).
    pub client_name: String,
    /// Acting user UUID (`userId`).
    pub user_id: String,
    /// Pinned project UUID (`projectId`).
    pub project_id: String,
    /// Granted scopes (`scope`).
    pub scopes: Vec<McpOAuthScope>,
    /// Canonical MCP resource URL (`resource`).
    pub resource: String,
    /// The SSO sign-in the member approved it under (`ssoProviderType`, `ssoProviderId`,
    /// `ssoExpiresAt`), where the project asked for one: every use is held to it.
    pub sso: Option<SsoEvidence>,
    /// True once revoked (`deletedAt IS NOT NULL`).
    pub revoked: bool,
}

/// Persisted OAuth 2.1 token record (`"McpOAuthToken"`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredOAuthToken {
    /// Authorization code, access token, or refresh token.
    pub token_type: McpOAuthTokenType,
    /// Owning grant UUID (`mcpOAuthGrantId`).
    pub grant_id: String,
    /// Redirect URI bound to an authorization code (`redirectUri`).
    pub redirect_uri: Option<String>,
    /// PKCE S256 code challenge bound to an authorization code (`codeChallenge`).
    pub code_challenge: Option<String>,
    /// Expiration timestamp (`expiresAt`).
    pub expires_at: DateTime<Utc>,
    /// Atomic single-use consumption timestamp (`consumedAt`).
    pub consumed_at: Option<DateTime<Utc>>,
    /// True once revoked (`deletedAt IS NOT NULL`).
    pub revoked: bool,
}

/// Who initiated an OAuth grant revocation, for project audit-log attribution
/// (`RevocationEndpoint.ts` vs `McpOAuthGrantService.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RevocationActor {
    /// Member whose grant is being revoked (`userId`).
    pub user_id: String,
    /// Owning project (`tenantId`).
    pub project_id: String,
    /// Revoked grant UUID (`mcpOAuthGrantId`).
    pub grant_id: String,
    /// Client display name (`mcpClientName`).
    pub client_name: String,
}

/// Pluggable persistence backend for MCP OAuth 2.1 clients, grants, authorization codes,
/// access tokens, and rotating refresh tokens.
#[async_trait]
pub trait McpOAuthStore: Send + Sync + std::fmt::Debug {
    /// Persists a newly registered OAuth client (`"McpOAuthClient"`).
    async fn insert_client(
        &self,
        client: &RegisteredOAuthClient,
        now: DateTime<Utc>,
    ) -> Result<(), String>;

    /// Looks up a registered OAuth client by `client_id`.
    async fn find_client(&self, client_id: &str) -> Result<Option<RegisteredOAuthClient>, String>;

    /// Updates `"McpOAuthClient"."lastUsedAt"` when it is missing or older than a day
    /// (`McpOAuthClientService.touchLastUsed`), keeping active clients out of 90-day cleanup.
    async fn touch_client_last_used(
        &self,
        client_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), String>;

    /// Atomically creates a pending grant (`"McpOAuthGrant"`) and its initial authorization
    /// code (`"McpOAuthToken"`).
    async fn create_grant_with_code(
        &self,
        grant: &OAuthGrantRecord,
        code_hash: &str,
        code: &StoredOAuthToken,
        now: DateTime<Utc>,
    ) -> Result<(), String>;

    /// Looks up a live (non-revoked) token by its SHA-256 hex digest and expected type,
    /// returning both the token record and its live owning grant.
    async fn find_live_token(
        &self,
        token_hash: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(StoredOAuthToken, OAuthGrantRecord)>, String>;

    /// Atomically marks an unconsumed authorization code as consumed at `now`.
    /// Returns `Ok(true)` if this caller claimed it, or `Ok(false)` if already consumed/gone.
    async fn consume_auth_code(&self, token_hash: &str, now: DateTime<Utc>)
        -> Result<bool, String>;

    /// Removes or soft-deletes an expired token that is past retention.
    async fn delete_expired_token(&self, token_hash: &str) -> Result<(), String>;

    /// Atomically verifies `grant_id` is still active, marks `claim_refresh_hash` (if any)
    /// consumed at `now` if not already consumed, and inserts the new access + refresh token pair.
    /// Returns `Ok(Some(grant))` if issued, or `Ok(None)` if the grant was revoked/missing.
    #[allow(clippy::too_many_arguments)]
    async fn issue_token_pair(
        &self,
        grant_id: &str,
        claim_refresh_hash: Option<&str>,
        access_hash: &str,
        access_expires_at: DateTime<Utc>,
        refresh_hash: &str,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthGrantRecord>, String>;

    /// Atomically revokes `grant_id` and every token issued under it. When `actor` is
    /// `Some`, the audit trail attributes the revocation to that member via their client
    /// (`RevocationEndpoint`); when `None`, to OneUptime itself (`System`, e.g. replay).
    async fn revoke_grant_family(
        &self,
        grant_id: &str,
        now: DateTime<Utc>,
        actor: Option<&RevocationActor>,
    ) -> Result<(), String>;

    /// Revokes the grants `grant`'s client holds beside it for the same member and project, and
    /// every token issued under them (`McpOAuthGrantService.revokeEarlierGrantsOfClient`).
    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String>;
}

#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
struct OAuthMemoryState {
    clients: HashMap<String, RegisteredOAuthClient>,
    client_last_used_at: HashMap<String, DateTime<Utc>>,
    grants: HashMap<String, OAuthGrantRecord>,
    /// Keyed strictly by unkeyed SHA-256 hex digest of the token.
    tokens_by_hash: HashMap<String, StoredOAuthToken>,
}

/// In-memory [`McpOAuthStore`] for unit tests and single-process test fixtures.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryMcpOAuthStore {
    inner: RwLock<OAuthMemoryState>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryMcpOAuthStore {
    /// Creates an empty in-memory OAuth store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the last-used timestamp recorded for `client_id`, if present.
    pub fn client_last_used_at(&self, client_id: &str) -> Option<DateTime<Utc>> {
        self.inner
            .read()
            .client_last_used_at
            .get(client_id)
            .copied()
    }

    /// Sets the stored `lastUsedAt` timestamp for `client_id` in tests.
    pub fn set_client_last_used_at(&self, client_id: &str, when: DateTime<Utc>) {
        self.inner
            .write()
            .client_last_used_at
            .insert(client_id.to_owned(), when);
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl McpOAuthStore for InMemoryMcpOAuthStore {
    async fn insert_client(
        &self,
        client: &RegisteredOAuthClient,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let mut store = self.inner.write();
        store
            .clients
            .insert(client.client_id.clone(), client.clone());
        store
            .client_last_used_at
            .insert(client.client_id.clone(), now);
        Ok(())
    }

    async fn find_client(&self, client_id: &str) -> Result<Option<RegisteredOAuthClient>, String> {
        Ok(self.inner.read().clients.get(client_id).cloned())
    }

    async fn touch_client_last_used(
        &self,
        client_id: &str,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let mut store = self.inner.write();
        if !store.clients.contains_key(client_id) {
            return Ok(());
        }
        let threshold = now - ChronoDuration::days(1);
        let should_update = store
            .client_last_used_at
            .get(client_id)
            .is_none_or(|prev| *prev < threshold);
        if should_update {
            store.client_last_used_at.insert(client_id.to_owned(), now);
        }
        Ok(())
    }

    async fn create_grant_with_code(
        &self,
        grant: &OAuthGrantRecord,
        code_hash: &str,
        code: &StoredOAuthToken,
        _now: DateTime<Utc>,
    ) -> Result<(), String> {
        let mut store = self.inner.write();
        store.grants.insert(grant.grant_id.clone(), grant.clone());
        store
            .tokens_by_hash
            .insert(code_hash.to_owned(), code.clone());
        Ok(())
    }

    async fn find_live_token(
        &self,
        token_hash: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(StoredOAuthToken, OAuthGrantRecord)>, String> {
        let store = self.inner.read();
        let Some(token) = store
            .tokens_by_hash
            .get(token_hash)
            .filter(|t| t.token_type == token_type && !t.revoked)
            .cloned()
        else {
            return Ok(None);
        };
        let Some(grant) = store
            .grants
            .get(&token.grant_id)
            .filter(|g| !g.revoked)
            .cloned()
        else {
            return Ok(None);
        };
        Ok(Some((token, grant)))
    }

    async fn consume_auth_code(
        &self,
        token_hash: &str,
        now: DateTime<Utc>,
    ) -> Result<bool, String> {
        let mut store = self.inner.write();
        let Some(token) = store.tokens_by_hash.get_mut(token_hash) else {
            return Ok(false);
        };
        if token.revoked
            || token.token_type != McpOAuthTokenType::AuthorizationCode
            || token.consumed_at.is_some()
        {
            return Ok(false);
        }
        token.consumed_at = Some(now);
        Ok(true)
    }

    async fn delete_expired_token(&self, token_hash: &str) -> Result<(), String> {
        self.inner.write().tokens_by_hash.remove(token_hash);
        Ok(())
    }

    async fn issue_token_pair(
        &self,
        grant_id: &str,
        claim_refresh_hash: Option<&str>,
        access_hash: &str,
        access_expires_at: DateTime<Utc>,
        refresh_hash: &str,
        refresh_expires_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<OAuthGrantRecord>, String> {
        let mut store = self.inner.write();
        let Some(grant) = store.grants.get(grant_id).filter(|g| !g.revoked).cloned() else {
            return Ok(None);
        };
        if let Some(token) = claim_refresh_hash.and_then(|hash| store.tokens_by_hash.get_mut(hash))
        {
            token.consumed_at.get_or_insert(now);
        }
        store.tokens_by_hash.insert(
            access_hash.to_owned(),
            StoredOAuthToken {
                token_type: McpOAuthTokenType::AccessToken,
                grant_id: grant.grant_id.clone(),
                redirect_uri: None,
                code_challenge: None,
                expires_at: access_expires_at,
                consumed_at: None,
                revoked: false,
            },
        );
        store.tokens_by_hash.insert(
            refresh_hash.to_owned(),
            StoredOAuthToken {
                token_type: McpOAuthTokenType::RefreshToken,
                grant_id: grant.grant_id.clone(),
                redirect_uri: None,
                code_challenge: None,
                expires_at: refresh_expires_at,
                consumed_at: None,
                revoked: false,
            },
        );
        Ok(Some(grant))
    }

    async fn revoke_grant_family(
        &self,
        grant_id: &str,
        _now: DateTime<Utc>,
        _actor: Option<&RevocationActor>,
    ) -> Result<(), String> {
        let mut store = self.inner.write();
        store
            .grants
            .entry(grant_id.to_owned())
            .and_modify(|grant| grant.revoked = true);
        for tok in store.tokens_by_hash.values_mut() {
            if tok.grant_id == grant_id {
                tok.revoked = true;
            }
        }
        Ok(())
    }

    async fn revoke_earlier_grants(
        &self,
        grant: &OAuthGrantRecord,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let earlier: Vec<String> = self
            .inner
            .read()
            .grants
            .values()
            .filter(|held| {
                held.grant_id != grant.grant_id
                    && held.user_id == grant.user_id
                    && held.project_id == grant.project_id
                    && held.client_id == grant.client_id
            })
            .map(|held| held.grant_id.clone())
            .collect();
        for grant_id in earlier {
            self.revoke_grant_family(&grant_id, now, None).await?;
        }
        Ok(())
    }
}

/// Complete MCP OAuth 2.1 authorization engine.
pub struct McpOAuthServer {
    /// Canonical server OAuth config.
    pub config: McpOAuthConfig,
    /// Client ID Metadata Document resolver with SSRF guard & cache.
    pub cimd: Arc<CimdResolver>,
    /// Live uncached user/project/team/SSO access oracle.
    pub live_access: Arc<dyn LiveAccessChecker>,
    /// Fixed-window rate limiter.
    pub rate_limiter: Arc<McpRateLimiter>,
    /// Backing store for clients, grants, codes, and tokens.
    pub store: Arc<dyn McpOAuthStore>,
}

impl std::fmt::Debug for McpOAuthServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpOAuthServer")
            .field("issuer", &self.config.issuer())
            .field("disabled", &self.config.disabled)
            .finish()
    }
}

impl McpOAuthServer {
    /// Creates an `McpOAuthServer` backed by an in-memory store (for tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(
        config: McpOAuthConfig,
        cimd: Arc<CimdResolver>,
        live_access: Arc<dyn LiveAccessChecker>,
        rate_limiter: Arc<McpRateLimiter>,
    ) -> Self {
        Self::with_store(
            config,
            cimd,
            live_access,
            rate_limiter,
            Arc::new(InMemoryMcpOAuthStore::new()),
        )
    }

    /// Creates an `McpOAuthServer` backed by a pluggable [`McpOAuthStore`] (e.g. `PgMcpOAuthStore`).
    pub fn with_store(
        config: McpOAuthConfig,
        cimd: Arc<CimdResolver>,
        live_access: Arc<dyn LiveAccessChecker>,
        rate_limiter: Arc<McpRateLimiter>,
        store: Arc<dyn McpOAuthStore>,
    ) -> Self {
        Self {
            config,
            cimd,
            live_access,
            rate_limiter,
            store,
        }
    }

    fn ensure_enabled(&self) -> Result<(), OAuthError> {
        if self.config.disabled {
            return Err(OAuthError::new(
                StatusCode::NOT_FOUND,
                "oauth_disabled",
                "MCP OAuth is disabled on this server.",
            ));
        }
        Ok(())
    }

    /// Dynamic Client Registration (`POST /mcp/oauth/register`).
    pub async fn register_client(
        &self,
        metadata: ClientMetadata,
        now: DateTime<Utc>,
    ) -> Result<RegisterClientResponse, OAuthError> {
        self.ensure_enabled()?;
        let client_id = Uuid::new_v4().to_string();
        let auth_method = metadata.token_endpoint_auth_method;
        let client_secret =
            (auth_method != ClientAuthMethod::None).then(McpOAuthSecret::mint_client_secret);
        let record = RegisteredOAuthClient {
            client_id: client_id.clone(),
            client_name: metadata.client_name.clone(),
            client_uri: metadata.client_uri.clone(),
            redirect_uris: metadata.redirect_uris.clone(),
            token_endpoint_auth_method: auth_method,
            client_secret_hash: client_secret.as_deref().map(McpOAuthSecret::hash),
            is_cimd: false,
        };
        self.store
            .insert_client(&record, now)
            .await
            .map_err(|why| server_error(&why))?;

        Ok(RegisterClientResponse {
            client_id,
            client_id_issued_at: now.timestamp(),
            client_name: metadata.client_name,
            redirect_uris: metadata.redirect_uris,
            token_endpoint_auth_method: auth_method,
            grant_types: vec![
                "authorization_code".to_string(),
                "refresh_token".to_string(),
            ],
            response_types: vec!["code".to_string()],
            client_uri: metadata.client_uri,
            client_secret_expires_at: client_secret.as_ref().map(|_| 0),
            client_secret,
        })
    }

    /// The client `client_id` names, or `None` when there is no such client
    /// (`ClientResolver.resolve`). Errs only for a metadata document that could not be read or
    /// is not valid: that fix is the client's, not the member's.
    async fn find_client(
        &self,
        client_id: &str,
    ) -> Result<Option<RegisteredOAuthClient>, OAuthError> {
        if let Some(existing) = self
            .store
            .find_client(client_id)
            .await
            .map_err(|why| server_error(&why))?
        {
            return Ok(Some(existing));
        }
        if self.config.cimd_enabled
            && (CimdResolver::is_metadata_document_url(client_id)
                || (self.cimd.allow_http_for_tests && client_id.starts_with("http://")))
        {
            return self.cimd.resolve(client_id).await.map(Some);
        }
        Ok(None)
    }

    /// The client a token or revocation request authenticates as
    /// (`ClientAuthentication.authenticate`).
    ///
    /// A public client names itself with `client_id`; PKCE, not a secret, is what keeps its
    /// stolen code useless. A client that registered with a secret presents it as HTTP Basic or
    /// in the body - whichever it likes, but not both (RFC 6749 section 2.3). An unknown client
    /// or a wrong secret is `invalid_client` (401, with a Basic challenge for a client that used
    /// Basic); a request that authenticates two ways or names two clients is `invalid_request`.
    pub async fn authenticate_client(
        &self,
        authorization: Option<&str>,
        body_client_id: Option<&str>,
        body_client_secret: Option<&str>,
    ) -> Result<RegisteredOAuthClient, OAuthError> {
        let basic = match authorization {
            Some(value) => parse_basic_client_auth(value)?,
            None => None,
        };
        let body_client_id = present(body_client_id);
        let body_client_secret = present(body_client_secret);
        if basic.is_some() && body_client_secret.is_some() {
            return Err(invalid_request(
                "Send client credentials either in the Authorization header or in the request body, not both.",
            ));
        }
        if let (Some((basic_id, _)), Some(body_id)) = (&basic, body_client_id) {
            if basic_id != body_id {
                return Err(invalid_request(
                    "The client_id in the request body does not match the Authorization header.",
                ));
            }
        }
        let used_basic = basic.is_some();
        let (client_id, secret) = match &basic {
            Some((id, secret)) => (Some(id.as_str()), present(Some(secret.as_str()))),
            None => (body_client_id, body_client_secret),
        };
        let Some(client_id) = client_id else {
            return Err(invalid_client("client_id is required.", used_basic));
        };
        let client = match self.find_client(client_id).await {
            Ok(Some(client)) => client,
            Ok(None) => {
                return Err(invalid_client(
                    "Unknown client. Register the client again, then restart authorization.",
                    used_basic,
                ))
            }
            // A document that cannot be read right now keeps its temporarily_unavailable:
            // invalid_client is a verdict clients act on by forgetting their registration.
            Err(err) if err.code == "temporarily_unavailable" => return Err(err),
            Err(err) => return Err(invalid_client(err.description, used_basic)),
        };
        if client.token_endpoint_auth_method == ClientAuthMethod::None {
            return Ok(client);
        }
        let secret = secret.unwrap_or("");
        let expected = client.client_secret_hash.as_deref().unwrap_or("");
        if !McpOAuthSecret::is_valid_client_secret_shape(secret)
            || !McpOAuthSecret::is_hash_equal(&McpOAuthSecret::hash(secret), expected)
        {
            return Err(invalid_client("Client authentication failed.", used_basic));
        }
        Ok(client)
    }

    /// Checks an authorization request in the two stages the protocol requires
    /// (`AuthorizationRequest.resolveClientAndRedirectUri`, then `readState` and `parse`): who is
    /// asking and where a code would go, which a person is shown when they fail; then everything
    /// else, which the now-verified client is told where it is on the person's own machine
    /// ([`crate::authorization::authorization_location`]).
    ///
    /// `redirect_uri` is required even when the client registered only one: it is the one value
    /// that decides where a code is delivered, and every MCP client sends it.
    pub async fn check_authorization(
        &self,
        params: AuthorizeParams,
    ) -> Result<McpOAuthAuthorizationRequest, AuthorizationRefusal> {
        use AuthorizationDisplayErrorCode as Display;
        let refuse = |code| Err(AuthorizationRefusal::Display(code));
        if self.config.disabled {
            return refuse(Display::OAuthDisabled);
        }
        if params.client_id.is_empty() {
            return refuse(Display::MissingClientId);
        }
        // Only what the lookup said about the client is the client's problem; a document that
        // cannot be read right now is told apart from one that is not valid.
        let client = match self.find_client(&params.client_id).await {
            Ok(Some(client)) => client,
            Ok(None) => return refuse(Display::UnknownClient),
            Err(err) if err.code == "temporarily_unavailable" => {
                return refuse(Display::ClientMetadataUnavailable)
            }
            Err(_) => return refuse(Display::ClientMetadataInvalid),
        };
        if params.redirect_uri.is_empty() {
            return refuse(Display::MissingRedirectUri);
        }
        if !client
            .redirect_uris
            .iter()
            .any(|registered| redirect_uri_matches(&params.redirect_uri, registered))
        {
            return refuse(Display::RedirectUriMismatch);
        }

        // From here a problem is the client's to hear about, where it is on the person's own
        // machine. `state` is read first and on its own, so it can be echoed even when the rest
        // of the request is refused; a state that is itself unusable is simply not echoed.
        let redirect_uri = params.redirect_uri.clone();
        let state = read_state(&params.state).ok().flatten();
        self.parse_authorization(params, client)
            .map_err(|error| AuthorizationRefusal::Client {
                redirect_uri,
                state,
                error,
            })
    }

    /// Stage two of an authorization request (`AuthorizationRequest.parse`), in Node's order
    /// and words.
    fn parse_authorization(
        &self,
        params: AuthorizeParams,
        client: RegisteredOAuthClient,
    ) -> Result<McpOAuthAuthorizationRequest, OAuthError> {
        let state = read_state(&params.state)?;
        if params.response_type != "code" {
            let code = if params.response_type.is_empty() {
                "invalid_request"
            } else {
                "unsupported_response_type"
            };
            return Err(OAuthError::new(
                StatusCode::BAD_REQUEST,
                code,
                "response_type must be \"code\".",
            ));
        }
        if params.code_challenge.is_empty() {
            return Err(invalid_request(
                "code_challenge is required: this server requires PKCE.",
            ));
        }
        // RFC 7636 defaults a missing method to "plain", which is not offered: refused, not
        // defaulted.
        if params.code_challenge_method != Pkce::METHOD_S256 {
            return Err(invalid_request("code_challenge_method must be \"S256\"."));
        }
        if !Pkce::is_valid_code_challenge(&params.code_challenge) {
            return Err(invalid_request(
                "code_challenge is not a valid S256 challenge (43 base64url characters).",
            ));
        }
        let resource = self.config.resource();
        if let Some(requested) = params.resource.as_deref() {
            if !self.config.is_this_resource(requested) {
                return Err(invalid_target(&resource));
            }
        }
        let client_kind = if client.is_cimd {
            McpOAuthClientKind::MetadataDocument
        } else {
            McpOAuthClientKind::Registered
        };
        Ok(McpOAuthAuthorizationRequest {
            client_id: client.client_id,
            client_kind,
            client_name: client.client_name,
            client_uri: client.client_uri.filter(|uri| !uri.is_empty()),
            redirect_uri: params.redirect_uri,
            code_challenge: params.code_challenge,
            state,
            scopes: read_requested_scopes(&params.scope)?,
            resource,
        })
    }

    /// Records a member's approval of `request` in `project_id` with `scopes`, and issues the
    /// 5-minute single-use code its client collects the tokens with
    /// (`McpOAuthGrantService.createPendingGrant`, `McpOAuthTokenService.issueAuthorizationCode`).
    /// `sso` is the sign-in the project let them in by, where it asks for one.
    pub async fn grant_consent(
        &self,
        request: &McpOAuthAuthorizationRequest,
        user_id: &str,
        project_id: &str,
        scopes: Vec<McpOAuthScope>,
        sso: Option<SsoEvidence>,
        now: DateTime<Utc>,
    ) -> Result<String, OAuthError> {
        let grant_id = Uuid::new_v4().to_string();
        let code = McpOAuthSecret::mint(McpOAuthTokenType::AuthorizationCode);
        let grant = OAuthGrantRecord {
            grant_id: grant_id.clone(),
            client_id: request.client_id.clone(),
            client_name: request.client_name.clone(),
            user_id: user_id.to_string(),
            project_id: project_id.to_string(),
            scopes,
            resource: request.resource.clone(),
            sso,
            revoked: false,
        };
        let token = StoredOAuthToken {
            token_type: McpOAuthTokenType::AuthorizationCode,
            grant_id,
            redirect_uri: Some(request.redirect_uri.clone()),
            code_challenge: Some(request.code_challenge.clone()),
            expires_at: now + ChronoDuration::seconds(AUTH_CODE_TTL_SECS),
            consumed_at: None,
            revoked: false,
        };
        self.store
            .create_grant_with_code(&grant, &McpOAuthSecret::hash(&code), &token, now)
            .await
            .map_err(|why| server_error(&why))?;
        Ok(code)
    }

    /// Token Endpoint (`POST /mcp/oauth/token`): exchanges `authorization_code` or rotates `refresh_token`.
    ///
    /// `authorization` is the request's `Authorization` header, where a confidential client may
    /// present its credentials as HTTP Basic.
    pub async fn exchange_token(
        &self,
        params: TokenEndpointParams,
        authorization: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        self.ensure_enabled()?;
        let is_authorization_code = match present(Some(params.grant_type.as_str())) {
            None => return Err(invalid_request("grant_type is required.")),
            Some("authorization_code") => true,
            Some("refresh_token") => false,
            Some(_) => {
                return Err(OAuthError::new(
                    StatusCode::BAD_REQUEST,
                    "unsupported_grant_type",
                    "grant_type must be \"authorization_code\" or \"refresh_token\".",
                ))
            }
        };
        // RFC 8707: a client may repeat the resource it wants the token for; it must be this one.
        if let Some(resource) = present(params.resource.as_deref()) {
            if !self.config.is_this_resource(resource) {
                return Err(invalid_target(&self.config.resource()));
            }
        }
        let client = self
            .authenticate_client(
                authorization,
                params.client_id.as_deref(),
                params.client_secret.as_deref(),
            )
            .await?;
        let issued = if is_authorization_code {
            self.exchange_auth_code(&client, &params, now).await?
        } else {
            self.exchange_refresh_token(&client, &params, now).await?
        };
        if !client.is_cimd {
            if let Err(error) = self
                .store
                .touch_client_last_used(&client.client_id, now)
                .await
            {
                tracing::warn!(%error, "MCP OAuth: could not update client lastUsedAt.");
            }
        }
        Ok(issued)
    }

    async fn exchange_auth_code(
        &self,
        client: &RegisteredOAuthClient,
        params: &TokenEndpointParams,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        let Some(code) = present(params.code.as_deref()) else {
            return Err(invalid_request("code is required."));
        };
        let Some(verifier) = present(params.code_verifier.as_deref()) else {
            return Err(invalid_request(
                "code_verifier is required: this server requires PKCE.",
            ));
        };
        let grant = self.spend_code(client, code, params, verifier, now).await?;
        // The member approved a moment ago, but a moment is long enough to be blocked or removed
        // in, so they are asked again, the way every later use of the grant will be.
        if let Err(err) = self
            .check_grant_access(&grant, INVALID_CODE_DESCRIPTION)
            .await
        {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(err);
        }
        let issued = self
            .issue_tokens(&grant.grant_id, None, INVALID_CODE_DESCRIPTION, now)
            .await?;
        // A registered client's id is its installation's own, so one that connects again
        // replaces what it held before. A metadata document's is shared by every installation of
        // the client: replacing there would sign out a member's other ones. What could not be
        // removed stays what it was; the client keeps the tokens it has just been given.
        if !client.is_cimd {
            if let Err(error) = self.store.revoke_earlier_grants(&grant, now).await {
                tracing::warn!(%error, "MCP OAuth: could not remove a client's earlier grants.");
            }
        }
        Ok(issued)
    }

    /// Claims an authorization code for `client`, as `TokenEndpoint.exchangeAuthorizationCode`
    /// does before it issues anything.
    ///
    /// A code is good only for the client it was issued to, and that is checked before anything
    /// else happens to it, so another client presenting it can neither spend it nor revoke what
    /// it issued. A code presented twice was intercepted or repeated - the two cannot be told
    /// apart - so whatever the first exchange issued is revoked (OAuth 2.1 section 4.1.3). Once
    /// claimed, a code is spent whatever happens: it gets one attempt, and a failed attempt takes
    /// the grant it would have activated with it.
    async fn spend_code(
        &self,
        client: &RegisteredOAuthClient,
        code: &str,
        params: &TokenEndpointParams,
        verifier: &str,
        now: DateTime<Utc>,
    ) -> Result<OAuthGrantRecord, OAuthError> {
        let invalid = || invalid_grant(INVALID_CODE_DESCRIPTION);
        let Some((hash, token, grant)) = self
            .find_live_secret(code, McpOAuthTokenType::AuthorizationCode)
            .await?
        else {
            return Err(invalid());
        };
        if grant.client_id != client.client_id {
            return Err(invalid());
        }
        if token.consumed_at.is_some() {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(invalid());
        }
        if now >= token.expires_at {
            return Err(invalid());
        }
        let claimed = self
            .store
            .consume_auth_code(&hash, now)
            .await
            .map_err(|why| server_error(&why))?;
        if !claimed {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(invalid());
        }
        // OAuth 2.1 no longer asks for the redirect URI here (PKCE does its job), so it may be
        // left out; one that is sent must be the one the code was delivered to.
        let redirect_uri_matches = present(params.redirect_uri.as_deref())
            .is_none_or(|uri| token.redirect_uri.as_deref() == Some(uri));
        let challenge = token.code_challenge.as_deref().unwrap_or_default();
        if !redirect_uri_matches || !Pkce::verify(verifier, challenge) {
            self.revoke_grant(&grant.grant_id, now).await;
            return Err(invalid());
        }
        Ok(grant)
    }

    async fn exchange_refresh_token(
        &self,
        client: &RegisteredOAuthClient,
        params: &TokenEndpointParams,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        let Some(refresh_token) = present(params.refresh_token.as_deref()) else {
            return Err(invalid_request("refresh_token is required."));
        };
        let invalid = || invalid_grant(INVALID_REFRESH_TOKEN_DESCRIPTION);
        let Some((hash, token, grant)) = self
            .find_live_secret(refresh_token, McpOAuthTokenType::RefreshToken)
            .await?
        else {
            return Err(invalid());
        };
        if grant.client_id != client.client_id {
            return Err(invalid());
        }
        if now >= token.expires_at {
            // Nothing can come of an expired token, so a day on it is let go.
            if now.signed_duration_since(token.expires_at).num_seconds()
                > EXPIRED_TOKEN_RETENTION_SECS
            {
                let _ = self.store.delete_expired_token(&hash).await;
            }
            return Err(invalid());
        }
        assert_scope_not_widened(&params.scope, &grant.scopes)?;
        // Rotated out a while ago and presented again: somebody holds a copy, so the grant
        // goes and both holders are signed out. Inside the grace period it is a retry of a
        // refresh whose answer was lost, or a second worker of the same client, and it gets
        // a pair of its own.
        if let Some(consumed_at) = token.consumed_at {
            if now.signed_duration_since(consumed_at).num_milliseconds()
                > REFRESH_REUSE_GRACE_SECS * 1000
            {
                self.revoke_grant(&grant.grant_id, now).await;
                return Err(invalid());
            }
        }
        // Asked before the token is spent, so a refusal leaves the client a refresh token that
        // still works rather than one that would look like a replay next time.
        self.check_grant_access(&grant, INVALID_REFRESH_TOKEN_DESCRIPTION)
            .await?;
        self.issue_tokens(
            &grant.grant_id,
            Some(&hash),
            INVALID_REFRESH_TOKEN_DESCRIPTION,
            now,
        )
        .await
    }

    async fn find_live_secret(
        &self,
        secret: &str,
        token_type: McpOAuthTokenType,
    ) -> Result<Option<(String, StoredOAuthToken, OAuthGrantRecord)>, OAuthError> {
        if !McpOAuthSecret::is_valid_shape(secret, token_type) {
            return Ok(None);
        }
        let hash = McpOAuthSecret::hash(secret);
        let found = self
            .store
            .find_live_token(&hash, token_type)
            .await
            .map_err(|why| server_error(&why))?;
        Ok(found.map(|(tok, grant)| (hash, tok, grant)))
    }

    /// Whether the member behind `grant` may still use it: `invalid_grant` with
    /// `invalid_description` when not, `server_error` when that could not be found out.
    async fn check_grant_access(
        &self,
        grant: &OAuthGrantRecord,
        invalid_description: &str,
    ) -> Result<(), OAuthError> {
        match self
            .live_access
            .check_live_access(&grant.user_id, &grant.project_id, grant.sso.as_ref())
            .await
        {
            Ok(Some(access)) if access.allows_mcp() => Ok(()),
            Ok(_) => Err(invalid_grant(invalid_description)),
            Err(why) => Err(server_error(&why)),
        }
    }

    /// Issues a pair for a grant this request has been allowed to use, spending the refresh
    /// token `claim` (by hash) if it is not spent yet.
    ///
    /// The grant can be revoked under the request - a replayed code or refresh token, while
    /// this one was asking about the member - and a pair issued from it then has nothing to
    /// belong to. That is the replay answer, `invalid_grant` (`TokenEndpoint.issueTokens`).
    async fn issue_tokens(
        &self,
        grant_id: &str,
        claim: Option<&str>,
        invalid_description: &str,
        now: DateTime<Utc>,
    ) -> Result<TokenEndpointResponse, OAuthError> {
        let at = McpOAuthSecret::mint(McpOAuthTokenType::AccessToken);
        let rt = McpOAuthSecret::mint(McpOAuthTokenType::RefreshToken);
        let at_hash = McpOAuthSecret::hash(&at);
        let rt_hash = McpOAuthSecret::hash(&rt);
        let access_expires_at = now + ChronoDuration::seconds(ACCESS_TOKEN_TTL_SECS);
        let refresh_expires_at = now + ChronoDuration::seconds(REFRESH_TOKEN_TTL_SECS);

        let Some(grant) = self
            .store
            .issue_token_pair(
                grant_id,
                claim,
                &at_hash,
                access_expires_at,
                &rt_hash,
                refresh_expires_at,
                now,
            )
            .await
            .map_err(|why| server_error(&why))?
        else {
            return Err(invalid_grant(invalid_description));
        };

        Ok(TokenEndpointResponse {
            access_token: at,
            token_type: "Bearer".to_string(),
            expires_in: ACCESS_TOKEN_TTL_SECS,
            refresh_token: rt,
            scope: McpOAuthScope::format_list(&grant.scopes),
        })
    }

    async fn revoke_grant(&self, grant_id: &str, now: DateTime<Utc>) {
        if let Err(error) = self.store.revoke_grant_family(grant_id, now, None).await {
            tracing::error!(grant_id, %error, "Failed to revoke MCP OAuth grant family");
        }
    }

    /// Token revocation (`POST /mcp/oauth/revoke`, RFC 7009; `RevocationEndpoint.ts`).
    ///
    /// Revoking either token of a connection ends all of it - the grant and everything issued
    /// under it - because a client that hands back its refresh token while its access token keeps
    /// working for an hour has not been disconnected. Only the client a token was issued to may
    /// revoke it; anything else is left alone, and the answer is the same either way, so the
    /// endpoint cannot be used to test tokens. Authorization codes are not revoked here.
    pub async fn revoke_token(
        &self,
        params: RevocationParams,
        authorization: Option<&str>,
    ) -> Result<(), OAuthError> {
        self.ensure_enabled()?;
        let client = self
            .authenticate_client(
                authorization,
                params.client_id.as_deref(),
                params.client_secret.as_deref(),
            )
            .await?;
        let Some(token) = present(params.token.as_deref()) else {
            return Err(invalid_request("token is required."));
        };
        let found = match self
            .find_live_secret(token, McpOAuthTokenType::RefreshToken)
            .await?
        {
            Some(found) => Some(found),
            None => {
                self.find_live_secret(token, McpOAuthTokenType::AccessToken)
                    .await?
            }
        };
        if let Some((_, _, grant)) =
            found.filter(|(_, _, grant)| grant.client_id == client.client_id)
        {
            let actor = RevocationActor {
                user_id: grant.user_id.clone(),
                project_id: grant.project_id.clone(),
                grant_id: grant.grant_id.clone(),
                client_name: grant.client_name.clone(),
            };
            if let Err(error) = self
                .store
                .revoke_grant_family(&grant.grant_id, Utc::now(), Some(&actor))
                .await
            {
                tracing::error!(
                    grant_id = %grant.grant_id,
                    %error,
                    "Failed to revoke MCP OAuth grant family"
                );
            }
        }
        Ok(())
    }

    /// Authenticates a Bearer `oumcp_at_*` access token with uncached live checks and mints a
    /// fresh 60s `McpDelegationToken` for the API calls it makes (never forwarding the raw OAuth
    /// token).
    pub async fn authenticate_access_token(
        &self,
        raw_token: &str,
        now: DateTime<Utc>,
    ) -> Result<AuthenticatedOAuthPrincipal, AccessTokenRefusal> {
        // Every refusal says the same thing: why a token is refused is for the logs, not for
        // whoever holds it (AccessTokenAuthenticator).
        let refused = || BearerChallenge::unauthorized(&self.config, INVALID_TOKEN_DESCRIPTION);
        if self.config.disabled
            || !McpOAuthSecret::is_valid_shape(raw_token, McpOAuthTokenType::AccessToken)
        {
            return Err(refused().into());
        }

        let token_hash = McpOAuthSecret::hash(raw_token);
        let (stored, grant) = self
            .store
            .find_live_token(&token_hash, McpOAuthTokenType::AccessToken)
            .await
            .map_err(AccessTokenRefusal::LookupFailed)?
            .ok_or_else(refused)?;
        if stored.revoked
            || now >= stored.expires_at
            || grant.revoked
            || !self.config.is_this_resource(&grant.resource)
        {
            return Err(refused().into());
        }

        // Uncached live access check on EVERY tool invocation. A lookup that fails is not a
        // refusal: as in Node, where the exception reaches the App's error handler, the request
        // fails with a 500 and the client keeps its token to try again.
        let live = self
            .live_access
            .check_live_access(&grant.user_id, &grant.project_id, grant.sso.as_ref())
            .await
            .map_err(AccessTokenRefusal::LookupFailed)?
            .filter(LiveUserAccess::allows_mcp)
            .ok_or_else(refused)?;

        let can_write = McpOAuthScope::grants_write(&grant.scopes);
        let delegation_token = delegation_token(
            &grant,
            &live,
            can_write,
            &self.config.token_signing_key,
            now,
        )
        .ok_or_else(refused)?;

        Ok(AuthenticatedOAuthPrincipal {
            grant_id: grant.grant_id,
            client_id: grant.client_id,
            client_name: grant.client_name,
            user_id: live.user_id,
            user_email: live.user_email,
            user_name: live.user_name,
            project_id: grant.project_id,
            scopes: grant.scopes,
            can_write,
            permissions: live.permissions,
            delegation_token,
        })
    }

    /// The claims of a `McpDelegationToken` this server minted, read as the API reads them
    /// (`McpDelegationToken.verify`): one that is not, or is no longer, current is refused.
    #[cfg(any(test, feature = "testkit"))]
    pub fn verify_delegation_token(
        &self,
        raw_token: &str,
        now: DateTime<Utc>,
    ) -> Result<McpDelegationClaims, OAuthError> {
        verify_mcp_delegation_token(
            raw_token,
            &self.config.token_signing_key,
            now.timestamp_millis(),
        )
        .ok_or_else(|| {
            OAuthError::new(
                StatusCode::UNAUTHORIZED,
                "invalid_token",
                "Invalid or expired MCP delegation token",
            )
        })
    }
}

/// `McpDelegationToken.sign`, as `McpCredentialUtil.getApiHeaders` mints it for a call to the
/// API: Node's `v1.<claims>.<signature>`, signed with the key derived for the API's delegation
/// tokens and good for a minute, so the API checks it as it checks Node's. Claims the API would
/// refuse (an id that is not a UUID, an address `Email.isValid` refuses) are never signed.
pub(super) fn delegation_token(
    grant: &OAuthGrantRecord,
    live: &LiveUserAccess,
    can_write: bool,
    token_signing_key: &str,
    now: DateTime<Utc>,
) -> Option<String> {
    sign_mcp_delegation_token(
        &McpDelegationClaims {
            user_id: live.user_id.clone(),
            user_email: live.user_email.clone(),
            user_name: live.user_name.clone(),
            project_id: grant.project_id.clone(),
            grant_id: grant.grant_id.clone(),
            client_id: grant.client_id.clone(),
            client_name: grant.client_name.clone(),
            can_write,
        },
        token_signing_key,
        now.timestamp_millis(),
        DELEGATION_TOKEN_TTL_SECS.unsigned_abs(),
    )
}

/// A refresh may narrow the access it was issued with or keep it, never widen it
/// (RFC 6749 section 6); asking for more goes through the consent screen again.
pub(super) fn assert_scope_not_widened(
    scope: &ParamValue,
    granted: &[McpOAuthScope],
) -> Result<(), OAuthError> {
    let scope = match scope {
        ParamValue::Absent => return Ok(()),
        ParamValue::Text(scope) if scope.is_empty() => return Ok(()),
        ParamValue::Text(scope) if McpOAuthScope::is_well_formed(scope) => scope,
        _ => return Err(malformed_scope()),
    };
    let (requested, _unknown) = McpOAuthScope::parse_list(scope);
    if !McpOAuthScope::satisfies(granted, &requested) {
        return Err(OAuthError::new(
            StatusCode::BAD_REQUEST,
            "invalid_scope",
            "A refresh token cannot be exchanged for more access than it was issued with. Start authorization again to request more.",
        ));
    }
    Ok(())
}

/// What `WWW-Authenticate` says beside the 401 to a client that tried HTTP Basic and failed
/// (RFC 6749 section 5.2; `BASIC_CHALLENGE` in `ClientAuthentication.ts`). A public client that
/// sent no `Authorization` header is not told to.
pub const BASIC_CLIENT_CHALLENGE: &str = "Basic realm=\"OneUptime MCP\", charset=\"UTF-8\"";

const INVALID_BASIC_DESCRIPTION: &str =
    "The Authorization header is not valid HTTP Basic client credentials.";

/// Base64 the way `Buffer.from(value, "base64")` reads it: padding optional, stray low bits of
/// the last character ignored.
const LENIENT_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_padding_mode(DecodePaddingMode::Indifferent)
        .with_decode_allow_trailing_bits(true),
);

/// HTTP Basic client credentials (RFC 6749 section 2.3.1) from an `Authorization` header value,
/// as `ClientAuthentication.readBasicCredentials` reads them.
///
/// `Ok(None)` for any other scheme: a Bearer header at the token endpoint is simply not client
/// authentication. A Basic header that is not base64 of `<id>:<secret>`, each form-encoded, with
/// a non-empty id, is `invalid_client` with the Basic challenge.
pub fn parse_basic_client_auth(
    authorization: &str,
) -> Result<Option<(String, String)>, OAuthError> {
    let Some(encoded) = strip_auth_scheme(authorization, "Basic") else {
        return Ok(None);
    };
    let encoded = encoded.trim();
    let digits = encoded.trim_end_matches('=');
    let padding = encoded.len() - digits.len();
    if digits.is_empty()
        || padding > 2
        || !digits
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/')
    {
        return Err(invalid_client(INVALID_BASIC_DESCRIPTION, true));
    }
    // A last group of one character carries no whole byte; Buffer.from drops it.
    let whole = &digits[..digits.len() - usize::from(digits.len() % 4 == 1)];
    let decoded = LENIENT_BASE64.decode(whole).unwrap_or_default();
    let decoded = String::from_utf8_lossy(&decoded);
    let credentials = decoded
        .split_once(':')
        .filter(|(id, _)| !id.is_empty())
        .and_then(|(id, secret)| Some((form_decode(id)?, form_decode(secret)?)));
    match credentials {
        Some(credentials) => Ok(Some(credentials)),
        None => Err(invalid_client(INVALID_BASIC_DESCRIPTION, true)),
    }
}

/// The credentials after `scheme` in an `Authorization` header value, matched as
/// `/^<scheme>\s+(.*)$/i` matches them: the scheme in any case, then at least one space.
pub(crate) fn strip_auth_scheme<'a>(value: &'a str, scheme: &str) -> Option<&'a str> {
    let rest = value
        .get(..scheme.len())
        .filter(|head| head.eq_ignore_ascii_case(scheme))
        .and_then(|_| value.get(scheme.len()..))?;
    let credentials = rest.trim_start_matches(char::is_whitespace);
    (credentials.len() < rest.len()).then_some(credentials)
}

/// `decodeURIComponent(value.replace(/\+/g, " "))`: `None` where that throws - a `%` not
/// followed by two hex digits, or bytes that are not UTF-8.
pub(super) fn form_decode(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while let Some(&byte) = bytes.get(index) {
        match byte {
            b'+' => decoded.push(b' '),
            b'%' => {
                let hex = value
                    .get(index + 1..index + 3)
                    .filter(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))?;
                decoded.push(u8::from_str_radix(hex, 16).ok()?);
                index += 2;
            }
            other => decoded.push(other),
        }
        index += 1;
    }
    String::from_utf8(decoded).ok()
}

/// A parameter as `OAuthHttp.getString` reads it: an empty value is no value.
pub(super) fn present(value: Option<&str>) -> Option<&str> {
    value.filter(|v| !v.is_empty())
}

pub(super) fn invalid_request(description: impl Into<String>) -> OAuthError {
    OAuthError::new(StatusCode::BAD_REQUEST, "invalid_request", description)
}

pub(super) fn invalid_target(resource: &str) -> OAuthError {
    OAuthError::new(
        StatusCode::BAD_REQUEST,
        "invalid_target",
        format!("The resource must be {resource}."),
    )
}

/// The request's `state` (`AuthorizationRequest.readState`): kept even when empty, and anything
/// but one string of at most `MAX_STATE_LENGTH` UTF-16 units is refused - it rides in the ticket,
/// which has to fit in a URL and a cookie.
pub(super) fn read_state(state: &ParamValue) -> Result<Option<String>, OAuthError> {
    match state {
        ParamValue::Absent => Ok(None),
        ParamValue::Text(state) if js_length(state) <= MAX_STATE_LENGTH => Ok(Some(state.clone())),
        _ => Err(invalid_request(format!(
            "state must be a single value of at most {MAX_STATE_LENGTH} characters."
        ))),
    }
}

/// The access an authorization request asks for (`AuthorizationRequest.readScopes`).
///
/// Scopes this server does not issue are ignored, as RFC 6749 section 3.3 allows - clients
/// habitually append `openid`, `profile` or `email`. A request naming no access scope gets the
/// least there is, read-only, and write is spelled out as read and write.
pub(super) fn read_requested_scopes(scope: &ParamValue) -> Result<Vec<McpOAuthScope>, OAuthError> {
    let scope = match scope {
        ParamValue::Absent => return Ok(vec![McpOAuthScope::Read]),
        ParamValue::Text(scope) if scope.is_empty() => return Ok(vec![McpOAuthScope::Read]),
        ParamValue::Text(scope) if McpOAuthScope::is_well_formed(scope) => scope,
        _ => return Err(malformed_scope()),
    };
    let (mut scopes, _ignored) = McpOAuthScope::parse_list(scope);
    if !scopes.contains(&McpOAuthScope::Read) {
        scopes.insert(0, McpOAuthScope::Read);
    }
    Ok(scopes)
}

/// A `scope` that is not one space-delimited list of scope names - or not one string at all.
pub(super) fn malformed_scope() -> OAuthError {
    OAuthError::new(
        StatusCode::BAD_REQUEST,
        "invalid_scope",
        "scope must be a space-delimited list of scope names.",
    )
}

pub(super) fn invalid_grant(description: &str) -> OAuthError {
    OAuthError::new(StatusCode::BAD_REQUEST, "invalid_grant", description)
}

/// A fault of ours; the cause, `why`, goes to the log, never into the response.
pub(crate) fn server_error(why: &str) -> OAuthError {
    ou_runtime::requests::failed_because(why);
    OAuthError::new(
        StatusCode::INTERNAL_SERVER_ERROR,
        "server_error",
        "The authorization server encountered an unexpected error.",
    )
}

pub(super) fn invalid_client(description: impl Into<String>, used_basic: bool) -> OAuthError {
    let err = OAuthError::new(StatusCode::UNAUTHORIZED, "invalid_client", description);
    if used_basic {
        err.with_challenge(BASIC_CLIENT_CHALLENGE)
    } else {
        err
    }
}
