//! Handshake credential extraction, `RealtimeJoinAccess`, `RealtimeReaders`
//! (30s TTL / 10,000-entry LRU), `RealtimeAudience` (dedup + bounded concurrency),
//! `RealtimeSessions` (60s renewal notice, hard expiry, 10k/1h ended-session LRU),
//! and `RealtimeAccessChanges` (all 8 access-change kinds, chunked <=500).

use crate::rooms::JoinOutcome;
use async_trait::async_trait;
use http::HeaderMap;
use ou_db_pg::InteractionProps;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;
use tokio::sync::Semaphore;

/// Reader cache TTL (`30 seconds`, matching `RealtimeReaders.ENTRY_TTL_IN_MS`).
pub const READER_CACHE_TTL_MS: u64 = 30_000;

/// Maximum cached readers (`10_000`, matching `RealtimeReaders.MAX_ENTRIES`).
pub const READER_CACHE_MAX_ENTRIES: usize = 10_000;

/// Renewal warning lead time before token expiry (`60 seconds`, `RENEWAL_NOTICE_IN_MS`).
pub const SESSION_RENEWAL_NOTICE_MS: u64 = 60_000;

/// How long ended sessions are remembered (`1 hour`, `ENDED_MEMORY_IN_MS`).
pub const SESSION_ENDED_MEMORY_MS: u64 = 60 * 60 * 1000;

/// Maximum remembered ended sessions (`10_000`, `MAX_ENDED_ENTRIES`).
pub const SESSION_MAX_ENDED_ENTRIES: usize = 10_000;

/// Global concurrent audience read limit (`READ_LIMITS.maxRunning = 8`).
pub const AUDIENCE_MAX_RUNNING: usize = 8;

/// Per-project concurrent audience read limit (`READ_LIMITS.maxRunningPerProject = 4`).
pub const AUDIENCE_MAX_RUNNING_PER_PROJECT: usize = 4;

/// Valkey/PubSub channel for cross-replica access changes (`RealtimeAccessChanges.CHANNEL`).
pub const ACCESS_CHANGES_CHANNEL: &str = "oneuptime:realtime:access-changes";

/// Maximum session IDs carried in one `SessionsEnded` message (`MAX_SESSIONS_PER_MESSAGE = 500`).
pub const MAX_SESSIONS_PER_MESSAGE: usize = 500;

/// Clock abstraction for deterministic TTL and session-expiry testing.
pub trait RealtimeClock: Send + Sync + std::fmt::Debug {
    /// Current UNIX epoch timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Production wall clock backed by `SystemTime::now()`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRealtimeClock;

impl RealtimeClock for SystemRealtimeClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }
}

/// Controllable clock for unit and integration tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug)]
pub struct ManualRealtimeClock {
    now_ms: AtomicU64,
}

#[cfg(any(test, feature = "testkit"))]
impl ManualRealtimeClock {
    /// Creates a clock starting at `initial_ms`.
    pub fn new(initial_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(initial_ms),
        }
    }

    /// Advances the clock by `delta_ms` milliseconds.
    pub fn advance_ms(&self, delta_ms: u64) {
        self.now_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }

    /// Sets the clock to an exact millisecond timestamp.
    pub fn set_ms(&self, value_ms: u64) {
        self.now_ms.store(value_ms, Ordering::SeqCst);
    }
}

#[cfg(any(test, feature = "testkit"))]
impl RealtimeClock for ManualRealtimeClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

// ============================================================================
// 1. Handshake Cookie & Header Credential Extraction
// ============================================================================

/// Credentials extracted from a Socket.IO / Engine.IO HTTP handshake.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct HandshakeCredentials {
    /// `Authorization: Bearer <token>` header value, if present.
    pub bearer_token: Option<String>,
    /// `user-token` cookie value, if present.
    pub user_token_cookie: Option<String>,
    /// Project-scoped SSO tokens keyed by lowercased `project_id`
    /// (from `sso-<projectId>` cookies, then the `x-sso-tokens` header).
    pub sso_tokens: HashMap<String, String>,
    /// Instance-wide global SSO token (from `global-sso-token` cookie or `x-global-sso-token`).
    pub global_sso_token: Option<String>,
    /// The handshake's headers as they came, for the checks that read the request the API's
    /// way (a project's SSO requirement reads its sign-ins from them, `isSsoSatisfiedForProject`).
    pub headers: HeaderMap,
}

/// Tokens are credentials: only whether each is there is printed.
impl std::fmt::Debug for HandshakeCredentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandshakeCredentials")
            .field("has_bearer_token", &self.bearer_token.is_some())
            .field("has_user_token_cookie", &self.user_token_cookie.is_some())
            .field(
                "sso_token_projects",
                &self.sso_tokens.keys().collect::<Vec<_>>(),
            )
            .field("has_global_sso_token", &self.global_sso_token.is_some())
            .finish_non_exhaustive()
    }
}

impl HandshakeCredentials {
    /// Extracts access and SSO tokens from HTTP handshake headers (`Cookie`,
    /// `Authorization: Bearer`, `x-sso-tokens`, `x-global-sso-token`), as the API reads
    /// them from a request of the same browser (`RealtimeJoinAccess.getHandshakeRequest`):
    /// headers as Node's HTTP parser hands them on, cookies as cookie-parser reads them.
    ///
    /// Two differences, both because only the provider can read an SSO token: a
    /// `sso-<project>` cookie or an `x-sso-tokens` entry is kept for the project its name
    /// or key gives, where Node keeps it for the project inside the token after verifying
    /// it; the provider verifies it for the project it is asked about. And cookie-parser's
    /// `j:` JSON cookies are taken as they are: no OneUptime cookie is one.
    pub fn from_headers(headers: &HeaderMap) -> Self {
        let cookies = parse_cookies(headers);
        let cookie = |name: &str| cookies.get(name).filter(|v| !v.is_empty()).cloned();

        let mut sso_tokens = HashMap::new();
        for (name, value) in &cookies {
            let project = name
                .strip_prefix("sso-")
                .map(|p| p.trim().to_ascii_lowercase());
            if let Some(project) = project.filter(|p| !p.is_empty() && !value.is_empty()) {
                sso_tokens.insert(project, value.clone());
            }
        }
        // A JSON object of project ids to sign-ins; a header that is not one holds none.
        let header_tokens = joined_header(headers, "x-sso-tokens", ", ")
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok());
        if let Some(serde_json::Value::Object(entries)) = header_tokens {
            for (project, token) in entries {
                // No project is "", so no sign-in is kept for it.
                if let serde_json::Value::String(token) = token {
                    if !token.is_empty() && !project.is_empty() {
                        sso_tokens.insert(project.to_ascii_lowercase(), token);
                    }
                }
            }
        }

        Self {
            // Node keeps the first Authorization header, and takes "Bearer " exactly.
            bearer_token: headers
                .get(http::header::AUTHORIZATION)
                .map(node_value)
                .and_then(|value| value.strip_prefix("Bearer ").map(str::to_string))
                .filter(|token| !token.is_empty()),
            user_token_cookie: cookie("user-token"),
            sso_tokens,
            global_sso_token: cookie("global-sso-token").or_else(|| {
                joined_header(headers, "x-global-sso-token", ", ").filter(|v| !v.is_empty())
            }),
            headers: headers.clone(),
        }
    }

    /// Returns the active access token: the `user-token` cookie, else `Authorization: Bearer`
    /// (`getAccessTokenFromExpressRequest`).
    pub fn access_token(&self) -> Option<&str> {
        self.user_token_cookie
            .as_deref()
            .or(self.bearer_token.as_deref())
    }

    /// Returns the project-specific SSO token for `project_id`, if present.
    #[cfg(any(test, feature = "testkit"))]
    pub fn sso_token_for(&self, project_id: &str) -> Option<&str> {
        self.sso_tokens
            .get(&project_id.trim().to_ascii_lowercase())
            .map(String::as_str)
    }
}

/// A header value as Node's HTTP parser hands it on: its bytes read as Latin-1, without the
/// spaces and tabs around it.
fn node_value(value: &http::HeaderValue) -> String {
    let text: String = value
        .as_bytes()
        .iter()
        .map(|&byte| char::from(byte))
        .collect();
    text.trim_matches([' ', '\t']).to_string()
}

/// Every line of a header joined as Node joins a repeated one, or `None` without one.
fn joined_header(headers: &HeaderMap, name: &str, separator: &str) -> Option<String> {
    let lines: Vec<String> = headers.get_all(name).iter().map(node_value).collect();
    (!lines.is_empty()).then(|| lines.join(separator))
}

/// A request's cookies as cookie-parser reads them (cookie 0.7.2): the `Cookie` lines joined
/// with `; `, pairs without `=` skipped, the first value of a name kept, spaces and tabs
/// and one pair of quotes around a value dropped, and `%`-escapes decoded where
/// `decodeURIComponent` can decode them.
fn parse_cookies(headers: &HeaderMap) -> HashMap<String, String> {
    let mut cookies = HashMap::new();
    let header = joined_header(headers, "cookie", "; ").unwrap_or_default();
    for pair in header.split(';') {
        let Some((name, value)) = pair.split_once('=') else {
            continue;
        };
        let mut value = value.trim_matches([' ', '\t']);
        if value.starts_with('"') && value.ends_with('"') {
            // A lone `"` is both quotes, and leaves nothing.
            value = value.get(1..value.len() - 1).unwrap_or_default();
        }
        cookies
            .entry(name.trim_matches([' ', '\t']).to_string())
            .or_insert_with(|| decode_uri_component(value).unwrap_or_else(|| value.to_string()));
    }
    cookies
}

/// JavaScript's `decodeURIComponent`: `None` where it throws (a `%` not followed by two hex
/// digits, or escapes that are not UTF-8).
fn decode_uri_component(text: &str) -> Option<String> {
    let mut decoded = String::with_capacity(text.len());
    let mut escaped: Vec<u8> = Vec::new();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c == '%' {
            let high = chars.next().and_then(|h| h.to_digit(16))?;
            let low = chars.next().and_then(|l| l.to_digit(16))?;
            escaped.push(u8::try_from(high * 16 + low).ok()?);
            continue;
        }
        decoded.push_str(std::str::from_utf8(&escaped).ok()?);
        escaped.clear();
        decoded.push(c);
    }
    decoded.push_str(std::str::from_utf8(&escaped).ok()?);
    Some(decoded)
}

// ============================================================================
// 2. Pluggable RealtimeAuthProvider & Session Types
// ============================================================================

/// Error returned when a backing auth or permission lookup fails transiently.
#[derive(Debug, Error)]
#[error("realtime auth provider error: {0}")]
pub struct AuthProviderError(pub String);

/// Identity stored on a socket after joining (`RealtimeReaderIdentity`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeReaderIdentity {
    /// Authenticated user UUID.
    pub user_id: String,
    /// Whether the user's token asserted master-admin authority.
    pub is_master_admin: bool,
}

/// Session timing facts used to enforce dynamic server session lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionFacts {
    /// Timestamp (ms) when sign-in began.
    pub signed_in_at_ms: u64,
    /// Timestamp (ms) of last recorded user activity.
    pub last_active_at_ms: u64,
    /// Whether this sign-in was established via SSO.
    pub is_sso_sign_in: bool,
}

/// How long a session may go unused when the server sets no idle timeout: 30 days
/// (`DEFAULT_SESSION_IDLE_TIMEOUT_IN_MINUTES`).
pub const DEFAULT_SESSION_IDLE_TIMEOUT_MS: u64 = 30 * 24 * 60 * 60 * 1000;

/// What one kind of sign-in is held to (`SessionLengthRule`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLengthRule {
    /// How long a session lasts from its sign-in, in milliseconds; `None` for no limit.
    pub length_ms: Option<u64>,
    /// How long a session may go unused, in milliseconds; `None` for the default
    /// (`DEFAULT_SESSION_IDLE_TIMEOUT_MS`).
    pub idle_timeout_ms: Option<u64>,
}

/// The server's session lengths (`SessionLengths`): a rule for sign-ins that are not SSO and
/// one for SSO sign-ins, which is a copy of the first unless the server sets SSO's apart
/// (`toSessionLengths`). The default sets neither: a session may then go 30 days unused.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionLengths {
    /// For a password, a passkey, Sign in with Microsoft: every sign-in that is not SSO.
    pub standard: SessionLengthRule,
    /// For an SSO sign-in.
    pub sso: SessionLengthRule,
}

impl SessionLengths {
    /// When a session with `facts` ends under these lengths (`getSessionEnd`): its rule's
    /// length after its sign-in, or its idle timeout after its last use, whichever is first.
    pub fn session_end_ms(&self, facts: &SessionFacts) -> u64 {
        let rule = if facts.is_sso_sign_in {
            self.sso
        } else {
            self.standard
        };
        let idle_ends_at = facts.last_active_at_ms.saturating_add(
            rule.idle_timeout_ms
                .unwrap_or(DEFAULT_SESSION_IDLE_TIMEOUT_MS),
        );
        rule.length_ms.map_or(idle_ends_at, |length| {
            idle_ends_at.min(facts.signed_in_at_ms.saturating_add(length))
        })
    }
}

/// Session state attached to an authenticated realtime socket (`RealtimeSocketSession`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeSocketSession {
    /// Authenticated user UUID.
    pub user_id: String,
    /// Whether the token asserted master-admin authority.
    pub is_master_admin: bool,
    /// Optional `UserSession` UUID.
    pub session_id: Option<String>,
    /// Access token `iat` timestamp in milliseconds.
    pub issued_at_ms: u64,
    /// Effective session expiry timestamp in milliseconds.
    pub expires_at_ms: u64,
    /// Optional session facts for dynamic session-length enforcement.
    pub session_facts: Option<SessionFacts>,
}

impl RealtimeSocketSession {
    /// Projects this session down to its `RealtimeReaderIdentity`.
    pub fn identity(&self) -> RealtimeReaderIdentity {
        RealtimeReaderIdentity {
            user_id: self.user_id.clone(),
            is_master_admin: self.is_master_admin,
        }
    }
}

/// Cached per-person, per-project reader context (`RealtimeReader`).
#[derive(Debug, Clone)]
pub struct RealtimeReader {
    /// Composite cache key `{user_id}|{project_id}|{master-admin|user}`.
    pub key: String,
    /// Reader identity.
    pub identity: RealtimeReaderIdentity,
    /// Lowercased project UUID.
    pub project_id: String,
    /// Effective master-admin standing (verified against account, not just token).
    pub effective_master_admin: bool,
    /// Team IDs held by this user in `project_id`.
    pub team_ids: Vec<String>,
    /// Who the reader reads as (`RealtimeReader.props`): what a read of the project's records
    /// is checked with.
    props: Arc<InteractionProps>,
    /// Optional memoized read answers scoped to this cached reader's lifetime.
    remembered: Arc<Mutex<HashMap<String, Vec<String>>>>,
    /// Memoized yes-or-no answers (`reads-every-record:<table>`, `postmortem-document-read:<id>`),
    /// scoped as `remembered` is.
    remembered_answers: Arc<Mutex<HashMap<String, bool>>>,
    /// Memoized analytics (ClickHouse) resource read scopes (`analytics-read-scope:<table>`),
    /// scoped to this cached reader's lifetime (Node's `AnalyticsDatabaseService.getRealtimeReadAccess`).
    remembered_analytics_scopes: Arc<Mutex<HashMap<String, AnalyticsReadScope>>>,
}

/// Resource-owner read scope for an analytics (ClickHouse) model (`TelemetryReadScope`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnalyticsReadScope {
    /// Allowed owner resource IDs (e.g. `serviceId`), lowercased; `None` means all
    /// resources in the project except `blocked_ids`.
    pub readable_ids: Option<HashSet<String>>,
    /// Explicitly blocked owner resource IDs, lowercased.
    pub blocked_ids: HashSet<String>,
}

impl AnalyticsReadScope {
    /// Scope permitting every resource in the project (no allow-list and no blocks).
    #[cfg(any(test, feature = "testkit"))]
    pub fn project_wide() -> Self {
        Self {
            readable_ids: None,
            blocked_ids: HashSet::new(),
        }
    }

    /// Scope permitting no resources.
    #[cfg(any(test, feature = "testkit"))]
    pub fn nothing() -> Self {
        Self {
            readable_ids: Some(HashSet::new()),
            blocked_ids: HashSet::new(),
        }
    }

    /// Whether every row in the project is readable regardless of owner resource ID.
    pub fn is_project_wide(&self) -> bool {
        self.readable_ids.is_none() && self.blocked_ids.is_empty()
    }

    /// Exact match to Node's `TelemetryReadScopeUtil.isReadable`: empty owner IDs are
    /// readable only with project-wide scope; otherwise rejected if blocked, else allowed
    /// when `readable_ids` is `None` or contains the lowercased owner ID.
    pub fn is_readable(&self, owner_id: &str) -> bool {
        let normalized = owner_id.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            return self.is_project_wide();
        }
        if self.blocked_ids.contains(&normalized) {
            return false;
        }
        match &self.readable_ids {
            None => true,
            Some(allowed) => allowed.contains(&normalized),
        }
    }
}

/// Computes an analytics (ClickHouse) table's read scope for a realtime reader
/// (`AnalyticsDatabaseService.getRealtimeReadAccess`) without querying ClickHouse.
#[async_trait]
pub trait AnalyticsRealtimeAccess: Send + Sync + std::fmt::Debug {
    /// Returns the reader's read scope for `table_name`, or `AnalyticsReadScope::nothing()`
    /// if the reader lacks read permission on `table_name`.
    async fn read_scope(
        &self,
        props: &InteractionProps,
        table_name: &str,
    ) -> Result<AnalyticsReadScope, AuthProviderError>;
}

impl RealtimeReader {
    /// Creates a new `RealtimeReader`, reading as its person with no permission in the project
    /// until [`with_props`](Self::with_props) says what they hold.
    pub fn new(
        key: String,
        identity: RealtimeReaderIdentity,
        project_id: String,
        effective_master_admin: bool,
        team_ids: Vec<String>,
    ) -> Self {
        let mut props = if effective_master_admin {
            InteractionProps::master_admin(Some(identity.user_id.clone()))
        } else {
            InteractionProps::for_user(identity.user_id.clone(), None::<String>)
        };
        props.tenant_id = Some(project_id.clone());
        props.user_team_ids.clone_from(&team_ids);
        Self {
            key,
            identity,
            project_id,
            effective_master_admin,
            team_ids,
            props: Arc::new(props),
            remembered: Arc::new(Mutex::new(HashMap::new())),
            remembered_answers: Arc::new(Mutex::new(HashMap::new())),
            remembered_analytics_scopes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// This reader, reading as `props` (`RealtimeReaders.buildProps`).
    #[must_use]
    pub fn with_props(mut self, props: InteractionProps) -> Self {
        self.props = Arc::new(props);
        self
    }

    /// Who this reader reads as.
    pub fn props(&self) -> &InteractionProps {
        &self.props
    }

    /// A memoized yes-or-no answer kept with this reader, if there is one.
    pub fn get_remembered_answer(&self, cache_key: &str) -> Option<bool> {
        self.remembered_answers.lock().get(cache_key).copied()
    }

    /// Keeps a yes-or-no answer for the lifetime of this cached reader.
    pub fn set_remembered_answer(&self, cache_key: String, answer: bool) {
        self.remembered_answers.lock().insert(cache_key, answer);
    }

    /// Reads a memoized record-ID result kept with this reader, if present.
    pub fn get_remembered(&self, cache_key: &str) -> Option<Vec<String>> {
        self.remembered.lock().get(cache_key).cloned()
    }

    /// Stores a memoized record-ID result for the lifetime of this cached reader.
    pub fn set_remembered(&self, cache_key: String, ids: Vec<String>) {
        self.remembered.lock().insert(cache_key, ids);
    }

    /// Reads a memoized analytics read scope kept with this reader, if present.
    pub fn get_remembered_analytics_scope(&self, cache_key: &str) -> Option<AnalyticsReadScope> {
        self.remembered_analytics_scopes
            .lock()
            .get(cache_key)
            .cloned()
    }

    /// Stores a memoized analytics read scope for the lifetime of this cached reader.
    pub fn set_remembered_analytics_scope(&self, cache_key: String, scope: AnalyticsReadScope) {
        self.remembered_analytics_scopes
            .lock()
            .insert(cache_key, scope);
    }
}

/// Postmortem collaboration access level for a reader on an incident.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostmortemAccess {
    /// User may not read the incident.
    Denied,
    /// User may read the postmortem but not edit it.
    ReadOnly,
    /// User may read and collaboratively edit the postmortem.
    ReadWrite,
}

/// Decision returned by `RealtimeAuthProvider::authenticate_join`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeAuthResult {
    /// Handshake session is valid and permitted in the project.
    Allowed {
        /// Authenticated socket session.
        session: RealtimeSocketSession,
        /// Whether the user may read the requested model (always `true` for project usage).
        can_read_model: bool,
    },
    /// Missing, invalid, expired, or blocked user session.
    AuthenticationRequired,
    /// Project requires SSO not satisfied by the handshake credentials.
    SsoRequired,
    /// Valid session lacking membership/permission or project is blocked.
    NotAuthorized,
}

/// Pluggable authentication, authorization, and record-readability provider.
#[async_trait]
pub trait RealtimeAuthProvider: Send + Sync + std::fmt::Debug {
    /// Verifies handshake credentials and project access for a room join or recheck.
    async fn authenticate_join(
        &self,
        creds: &HandshakeCredentials,
        tenant_id: &str,
        model_name: Option<&str>,
    ) -> Result<HandshakeAuthResult, AuthProviderError>;

    /// Loads current reader permissions for `(identity, project_id)`, or `Ok(None)` if
    /// the user is blocked, removed from the project, or the project is blocked.
    async fn load_reader(
        &self,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError>;

    /// Fast-path check: returns `true` if `reader` may read EVERY record of `model_name`
    /// in `reader.project_id` without a per-batch DB query.
    async fn reads_every_record(&self, reader: &RealtimeReader, model_name: &str) -> bool;

    /// Returns the subset of `model_ids` that `reader` is permitted to read for `model_name`;
    /// with `include_deleted`, records already deleted count as they were (a delete is told
    /// once its records are gone).
    async fn get_readable_ids(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
        model_ids: &[String],
        include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError>;

    /// Like [`Self::get_readable_ids`], carrying optional per-record owner resource IDs
    /// (keyed by lowercased record ID) so analytics models can authorize deliveries without
    /// querying ClickHouse. Defaults to [`Self::get_readable_ids`].
    async fn get_readable_ids_with_owners(
        &self,
        reader: &RealtimeReader,
        model_name: &str,
        model_ids: &[String],
        owner_ids: &HashMap<String, String>,
        include_deleted: bool,
    ) -> Result<Vec<String>, AuthProviderError> {
        let _ = owner_ids;
        self.get_readable_ids(reader, model_name, model_ids, include_deleted)
            .await
    }

    /// What `reader` may do with the incident's postmortem now, as each page that opens it and
    /// each edit is asked about: never what was found before.
    async fn check_postmortem_access(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<PostmortemAccess, AuthProviderError> {
        let _ = (reader, incident_id);
        Ok(PostmortemAccess::ReadWrite)
    }

    /// Whether `reader` may read the incident's postmortem, as each edit and cursor sent to its
    /// open pages asks. The answer may be kept with the reader: the server asks
    /// [`Self::check_postmortem_access`] again once the incident or its owners change.
    async fn may_read_postmortem(
        &self,
        reader: &RealtimeReader,
        incident_id: &str,
    ) -> Result<bool, AuthProviderError> {
        self.check_postmortem_access(reader, incident_id)
            .await
            .map(|access| access != PostmortemAccess::Denied)
    }

    /// Resolves the authenticated person (`id`, `name`, `color`) stamped server-side into
    /// collaborative postmortem awareness updates (`PostmortemCollaboration.describePerson`).
    async fn describe_person(&self, user_id: &str) -> crate::postmortem::AwarenessPerson {
        crate::postmortem::AwarenessPerson::from_user_id(user_id, None)
    }

    /// Returns active server-wide session length rules, if configured.
    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        Ok(None)
    }

    /// Drops cached server-wide session length rules when `AccessChange::SessionLengthsChanged` arrives.
    fn forget_session_lengths(&self) {}

    /// Forgets what is kept of who may do what that `change` makes stale: told before anything
    /// is asked again because of it. Nothing for a provider that keeps nothing.
    fn access_changed(&self, _change: &AccessChange) {}
}

// ============================================================================
// 3. RealtimeReaders (30s TTL / 10,000-entry LRU cache)
// ============================================================================

#[derive(Debug, Clone)]
struct CachedReaderEntry {
    user_id: String,
    project_id: String,
    expires_at_ms: u64,
    last_used_seq: u64,
    reader: Option<RealtimeReader>,
}

/// Per-person, per-project reader permission cache (`30s` TTL, `10,000`-entry LRU).
#[derive(Debug)]
pub struct RealtimeReaders {
    ttl_ms: u64,
    max_entries: usize,
    clock: Arc<dyn RealtimeClock>,
    seq: AtomicU64,
    /// How many times readers were forgotten: counted, and compared, under the entries' lock.
    forgotten: AtomicU64,
    entries: Mutex<HashMap<String, CachedReaderEntry>>,
}

impl Default for RealtimeReaders {
    fn default() -> Self {
        Self::new()
    }
}

impl RealtimeReaders {
    /// Creates a cache with production defaults (`30s` TTL, `10,000` entries).
    pub fn new() -> Self {
        Self::with_config(
            READER_CACHE_TTL_MS,
            READER_CACHE_MAX_ENTRIES,
            Arc::new(SystemRealtimeClock),
        )
    }

    /// Creates a cache with custom TTL, capacity, and clock (for tests).
    pub fn with_config(ttl_ms: u64, max_entries: usize, clock: Arc<dyn RealtimeClock>) -> Self {
        Self {
            ttl_ms,
            max_entries: max_entries.max(1),
            clock,
            seq: AtomicU64::new(1),
            forgotten: AtomicU64::new(0),
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Canonical cache key matching `RealtimeReaders.getKey`:
    /// `{user_id_lower}|{project_id_lower}|{master-admin|user}`.
    pub fn key_for(identity: &RealtimeReaderIdentity, project_id: &str) -> String {
        let role = if identity.is_master_admin {
            "master-admin"
        } else {
            "user"
        };
        format!(
            "{}|{}|{role}",
            identity.user_id.trim().to_ascii_lowercase(),
            project_id.trim().to_ascii_lowercase()
        )
    }

    /// Returns a cached `RealtimeReader` or loads one from `provider` (errors are never cached,
    /// nor is one that was loading while readers were forgotten: it may be what was before).
    pub async fn get_reader(
        &self,
        provider: &dyn RealtimeAuthProvider,
        identity: &RealtimeReaderIdentity,
        project_id: &str,
    ) -> Result<Option<RealtimeReader>, AuthProviderError> {
        let key = Self::key_for(identity, project_id);
        let now = self.clock.now_ms();

        let forgotten = {
            let mut guard = self.entries.lock();
            if let Some(entry) = guard.get_mut(&key) {
                if entry.expires_at_ms > now {
                    entry.last_used_seq = self.seq.fetch_add(1, Ordering::Relaxed);
                    return Ok(entry.reader.clone());
                }
                guard.remove(&key);
            }
            self.forgotten.load(Ordering::Relaxed)
        };

        let loaded = provider.load_reader(identity, project_id).await?;
        let next_seq = self.seq.fetch_add(1, Ordering::Relaxed);

        {
            let mut guard = self.entries.lock();
            if self.forgotten.load(Ordering::Relaxed) != forgotten {
                return Ok(loaded);
            }
            // The cap is at least 1, so a full cache always has a least recently used entry.
            let least_recently_used = (!guard.contains_key(&key)
                && guard.len() >= self.max_entries)
                .then(|| oldest_key(&guard, |entry| entry.last_used_seq))
                .flatten();
            if let Some(evict_key) = least_recently_used {
                guard.remove(&evict_key);
            }
            guard.insert(
                key,
                CachedReaderEntry {
                    user_id: identity.user_id.trim().to_ascii_lowercase(),
                    project_id: project_id.trim().to_ascii_lowercase(),
                    expires_at_ms: now.saturating_add(self.ttl_ms),
                    last_used_seq: next_seq,
                    reader: loaded.clone(),
                },
            );
        }

        Ok(loaded)
    }

    /// Invalidates cached entries for `user_id` (optionally scoped to one `project_id`).
    pub fn forget_user(&self, user_id: &str, project_id: Option<&str>) {
        let u = user_id.trim().to_ascii_lowercase();
        let p = project_id.map(|id| id.trim().to_ascii_lowercase());
        let mut guard = self.entries.lock();
        self.forgotten.fetch_add(1, Ordering::Relaxed);
        guard.retain(|_, entry| {
            if entry.user_id != u {
                return true;
            }
            if let Some(ref target_proj) = p {
                return &entry.project_id != target_proj;
            }
            false
        });
    }

    /// Invalidates cached entries for every user in `project_id`.
    pub fn forget_project(&self, project_id: &str) {
        let p = project_id.trim().to_ascii_lowercase();
        let mut guard = self.entries.lock();
        self.forgotten.fetch_add(1, Ordering::Relaxed);
        guard.retain(|_, entry| entry.project_id != p);
    }

    /// Clears all cached readers.
    pub fn clear(&self) {
        let mut guard = self.entries.lock();
        self.forgotten.fetch_add(1, Ordering::Relaxed);
        guard.clear();
    }

    /// Number of entries currently stored.
    pub fn len(&self) -> usize {
        self.entries.lock().len()
    }

    /// Returns `true` if no entries are cached.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The key of `map`'s entry with the lowest `order`, if it has any.
fn oldest_key<V>(map: &HashMap<String, V>, order: impl Fn(&V) -> u64) -> Option<String> {
    map.iter()
        .min_by_key(|(_, value)| order(value))
        .map(|(key, _)| key.clone())
}

// ============================================================================
// 4. RealtimeAudience (dedup across tabs + reads_every_record + bounded concurrency)
// ============================================================================

/// Computes which record IDs each distinct listening user may read, deduplicating
/// across multiple sockets/tabs and enforcing bounded global + per-project concurrency.
#[derive(Debug)]
pub struct RealtimeAudience {
    global_limiter: Arc<Semaphore>,
    max_running_per_project: usize,
    project_limiters: Mutex<HashMap<String, Arc<Semaphore>>>,
}

impl Default for RealtimeAudience {
    fn default() -> Self {
        Self::new()
    }
}

/// Parameters for a single `RealtimeAudience::get_readable_ids` evaluation.
#[derive(Debug, Clone, Copy)]
pub struct AudienceQuery<'a> {
    /// Project/tenant UUID.
    pub tenant_id: &'a str,
    /// Model name (e.g. `"Incident"`).
    pub model_name: &'a str,
    /// Listener identities (automatically deduplicated per person across tabs).
    pub identities: &'a [RealtimeReaderIdentity],
    /// Record IDs to check readability for.
    pub model_ids: &'a [String],
    /// Optional memoization prefix scoped to each cached reader's lifetime.
    pub remember_as: Option<&'a str>,
    /// Whether records already deleted count: a delete event is told once its records are
    /// gone.
    pub include_deleted: bool,
}

impl RealtimeAudience {
    /// Creates an audience resolver with production concurrency limits (`8` global, `4` per project).
    pub fn new() -> Self {
        Self::with_limits(AUDIENCE_MAX_RUNNING, AUDIENCE_MAX_RUNNING_PER_PROJECT)
    }

    /// Creates an audience resolver with custom concurrency limits.
    pub fn with_limits(max_running: usize, max_running_per_project: usize) -> Self {
        Self {
            global_limiter: Arc::new(Semaphore::new(max_running.max(1))),
            max_running_per_project: max_running_per_project.max(1),
            project_limiters: Mutex::new(HashMap::new()),
        }
    }

    fn project_semaphore(&self, tenant_id_lower: &str) -> Arc<Semaphore> {
        let mut guard = self.project_limiters.lock();
        guard
            .entry(tenant_id_lower.to_string())
            .or_insert_with(|| Arc::new(Semaphore::new(self.max_running_per_project)))
            .clone()
    }

    /// Resolves readable lowercased record IDs per distinct `RealtimeReaders::key_for`
    /// identity. Never errors: a listener whose lookup fails reads nothing (fail-closed).
    #[cfg(any(test, feature = "testkit"))]
    pub async fn get_readable_ids(
        &self,
        provider: Arc<dyn RealtimeAuthProvider>,
        readers_cache: Arc<RealtimeReaders>,
        query: AudienceQuery<'_>,
    ) -> HashMap<String, HashSet<String>> {
        let empty = HashMap::new();
        self.get_readable_ids_with_owners(provider, readers_cache, query, &empty)
            .await
    }

    /// Resolves readable lowercased record IDs per distinct `RealtimeReaders::key_for`
    /// identity, forwarding `owner_ids` (keyed by lowercased record ID) for analytics
    /// model authorization. Never errors: a listener whose lookup fails reads nothing.
    pub async fn get_readable_ids_with_owners(
        &self,
        provider: Arc<dyn RealtimeAuthProvider>,
        readers_cache: Arc<RealtimeReaders>,
        query: AudienceQuery<'_>,
        owner_ids: &HashMap<String, String>,
    ) -> HashMap<String, HashSet<String>> {
        let mut distinct_ids: Vec<String> = query
            .model_ids
            .iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        distinct_ids.sort();
        distinct_ids.dedup();

        if distinct_ids.is_empty() || query.identities.is_empty() {
            return HashMap::new();
        }

        // Deduplicate per person across open sockets/tabs.
        let mut people: HashMap<String, RealtimeReaderIdentity> = HashMap::new();
        for identity in query.identities {
            let key = RealtimeReaders::key_for(identity, query.tenant_id);
            people.entry(key).or_insert_with(|| identity.clone());
        }

        let asked: HashSet<String> = distinct_ids.iter().cloned().collect();
        let tenant_lower = query.tenant_id.trim().to_ascii_lowercase();
        let project_sem = self.project_semaphore(&tenant_lower);
        let remember_as = query
            .remember_as
            .map(|prefix| format!("{prefix}:{}", distinct_ids.join(",")));
        let person = PersonQuery {
            provider: provider.as_ref(),
            readers: &readers_cache,
            tenant_id: query.tenant_id,
            model_name: query.model_name,
            ids: &distinct_ids,
            owner_ids,
            asked: &asked,
            remember_as: remember_as.as_deref(),
            include_deleted: query.include_deleted,
            project_limiter: &project_sem,
        };

        // Everyone at once, each held to the limits; one whose lookup fails reads nothing.
        let lookups = people.into_iter().map(|(reader_key, identity)| async move {
            let readable = self.readable_ids_of(person, &identity).await;
            (reader_key, readable.unwrap_or_default())
        });
        futures::future::join_all(lookups)
            .await
            .into_iter()
            .collect()
    }

    /// What one person may read of the records asked about, or `None` when they may read
    /// none of them: they are no longer a member, or a lookup failed.
    async fn readable_ids_of(
        &self,
        query: PersonQuery<'_>,
        identity: &RealtimeReaderIdentity,
    ) -> Option<HashSet<String>> {
        let reader = query
            .readers
            .get_reader(query.provider, identity, query.tenant_id)
            .await
            .ok()??;

        // Fast path: reader reads every record of this model with zero DB queries.
        if query
            .provider
            .reads_every_record(&reader, query.model_name)
            .await
        {
            return Some(query.asked.clone());
        }

        if let Some(kept) = query.remember_as.and_then(|key| reader.get_remembered(key)) {
            return Some(only_asked(kept, query.asked));
        }

        // Bounded concurrency: per-project permit + global permit. Neither semaphore is ever
        // closed, so both permits always come.
        let _project_permit = query.project_limiter.acquire().await.ok()?;
        let _global_permit = self.global_limiter.acquire().await.ok()?;
        let readable = query
            .provider
            .get_readable_ids_with_owners(
                &reader,
                query.model_name,
                query.ids,
                query.owner_ids,
                query.include_deleted,
            )
            .await
            .ok()?;
        if let Some(key) = query.remember_as {
            reader.set_remembered(key.to_string(), readable.clone());
        }
        Some(only_asked(readable, query.asked))
    }
}

/// What every person of one `RealtimeAudience::get_readable_ids` call is asked.
#[derive(Clone, Copy)]
struct PersonQuery<'a> {
    provider: &'a dyn RealtimeAuthProvider,
    readers: &'a RealtimeReaders,
    tenant_id: &'a str,
    model_name: &'a str,
    ids: &'a [String],
    owner_ids: &'a HashMap<String, String>,
    asked: &'a HashSet<String>,
    remember_as: Option<&'a str>,
    include_deleted: bool,
    project_limiter: &'a Semaphore,
}

/// The ids among `ids` that were asked about, lowercased: never a record nobody asked about.
fn only_asked(ids: Vec<String>, asked: &HashSet<String>) -> HashSet<String> {
    ids.into_iter()
        .map(|id| id.trim().to_ascii_lowercase())
        .filter(|id| asked.contains(id))
        .collect()
}

// ============================================================================
// 5. RealtimeSessions (60s renewal notice, hard expiry, 10k/1h ended LRU)
// ============================================================================

#[derive(Debug, Clone)]
struct LiveSocketEntry {
    session: RealtimeSocketSession,
    renewal_sent: bool,
}

#[derive(Debug, Clone, Copy)]
struct EndedSessionEntry {
    ended_at_ms: u64,
    seq: u64,
}

/// Tracks active socket sessions, renewal notices (`SessionExpiring` 60s before expiry),
/// hard expiry evictions, and the ended-session LRU (`10,000` entries, `1h` TTL).
#[derive(Debug)]
pub struct RealtimeSessions {
    renewal_notice_ms: u64,
    ended_memory_ms: u64,
    max_ended_entries: usize,
    clock: Arc<dyn RealtimeClock>,
    seq: AtomicU64,
    live: Mutex<HashMap<String, LiveSocketEntry>>,
    ended_sockets: Mutex<HashSet<String>>,
    ended: Mutex<HashMap<String, EndedSessionEntry>>,
}

impl Default for RealtimeSessions {
    fn default() -> Self {
        Self::new()
    }
}

impl RealtimeSessions {
    /// Creates a `RealtimeSessions` tracker with production defaults (`60s` renewal, `1h`/`10k` ended LRU).
    pub fn new() -> Self {
        Self::with_config(
            SESSION_RENEWAL_NOTICE_MS,
            SESSION_ENDED_MEMORY_MS,
            SESSION_MAX_ENDED_ENTRIES,
            Arc::new(SystemRealtimeClock),
        )
    }

    /// Creates a `RealtimeSessions` tracker with custom timings and clock (for tests).
    pub fn with_config(
        renewal_notice_ms: u64,
        ended_memory_ms: u64,
        max_ended_entries: usize,
        clock: Arc<dyn RealtimeClock>,
    ) -> Self {
        Self {
            renewal_notice_ms,
            ended_memory_ms,
            max_ended_entries: max_ended_entries.max(1),
            clock,
            seq: AtomicU64::new(1),
            live: Mutex::new(HashMap::new()),
            ended_sockets: Mutex::new(HashSet::new()),
            ended: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the clock timestamp in milliseconds.
    pub fn now_ms(&self) -> u64 {
        self.clock.now_ms()
    }

    /// Registers or updates a live socket's session (an earlier expiry always wins).
    pub fn begin(&self, socket_id: &str, session: RealtimeSocketSession) {
        let mut live = self.live.lock();
        if let Some(existing) = live.get_mut(socket_id) {
            let earlier_expiry = existing.session.expires_at_ms.min(session.expires_at_ms);
            existing.session = RealtimeSocketSession {
                expires_at_ms: earlier_expiry,
                ..session
            };
        } else {
            live.insert(
                socket_id.to_string(),
                LiveSocketEntry {
                    session,
                    renewal_sent: false,
                },
            );
        }
    }

    /// Returns the socket's active session, or `None` if not authenticated, ended, or expired.
    pub fn get_active_session(&self, socket_id: &str) -> Option<RealtimeSocketSession> {
        if self.ended_sockets.lock().contains(socket_id) {
            return None;
        }
        let now = self.clock.now_ms();
        let live = self.live.lock();
        live.get(socket_id)
            .filter(|e| e.session.expires_at_ms > now)
            .map(|e| e.session.clone())
    }

    /// Returns `true` if `socket_id`'s session has been ended (it may join no further rooms).
    pub fn has_ended(&self, socket_id: &str) -> bool {
        self.ended_sockets.lock().contains(socket_id)
    }

    /// Marks `socket_id` as ended and removes it from live tracking.
    /// Returns `true` iff this call transitioned the socket from active to ended.
    pub fn end_socket(&self, socket_id: &str) -> bool {
        self.live.lock().remove(socket_id);
        self.ended_sockets.lock().insert(socket_id.to_string())
    }

    /// Removes all per-socket state when the transport disconnects.
    pub fn forget_socket(&self, socket_id: &str) {
        self.live.lock().remove(socket_id);
        self.ended_sockets.lock().remove(socket_id);
    }

    /// Records ended sessions/user in the 10k/1h LRU and evicts all matching live sockets.
    /// Returns the list of evicted socket IDs.
    pub fn end_where(&self, user_id: Option<&str>, session_ids: &[String]) -> Vec<String> {
        let norm_user = user_id
            .map(|u| u.trim().to_ascii_lowercase())
            .filter(|u| !u.is_empty());
        let norm_sessions: HashSet<String> = session_ids
            .iter()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();

        if norm_user.is_none() && norm_sessions.is_empty() {
            return Vec::new();
        }

        // Record in ended LRU FIRST so concurrent joins immediately reject stale tokens.
        let now = self.clock.now_ms();
        if let Some(ref u) = norm_user {
            self.remember_ended(format!("user:{u}"), now);
        }
        for s in &norm_sessions {
            self.remember_ended(format!("session:{s}"), now);
        }

        let matching: Vec<String> = {
            let live = self.live.lock();
            live.iter()
                .filter_map(|(sid, entry)| {
                    let user_hit = norm_user
                        .as_deref()
                        .is_some_and(|u| entry.session.user_id.eq_ignore_ascii_case(u));
                    let sess_hit = entry
                        .session
                        .session_id
                        .as_deref()
                        .is_some_and(|s| norm_sessions.contains(&s.to_ascii_lowercase()));
                    (user_hit || sess_hit).then(|| sid.clone())
                })
                .collect()
        };

        let mut evicted = Vec::new();
        for sid in matching {
            if self.end_socket(&sid) {
                evicted.push(sid);
            }
        }
        evicted
    }

    /// Checks whether a session or user was recently ended (within `ended_memory_ms`) so
    /// joins with tokens issued before the end are rejected (`RealtimeSessions.wasEnded`).
    pub fn was_ended(&self, user_id: &str, session_id: Option<&str>, issued_at_ms: u64) -> bool {
        let now = self.clock.now_ms();
        if let Some(sid) = session_id.map(str::trim).filter(|s| !s.is_empty()) {
            let key = format!("session:{}", sid.to_ascii_lowercase());
            if self.get_live_ended(&key, now).is_some() {
                return true;
            }
        }
        let user_key = format!("user:{}", user_id.trim().to_ascii_lowercase());
        if let Some(entry) = self.get_live_ended(&user_key, now) {
            return issued_at_ms <= entry.ended_at_ms;
        }
        false
    }

    /// Re-evaluates all live sockets against updated server `SessionLengths` (`None`: none
    /// set, so only the default idle timeout). Returns socket IDs whose session has already
    /// ended under them.
    pub fn apply_session_lengths(&self, lengths: Option<SessionLengths>) -> Vec<String> {
        let lengths = lengths.unwrap_or_default();
        let now = self.clock.now_ms();
        let mut to_end = Vec::new();

        {
            let mut live = self.live.lock();
            for (sid, entry) in live.iter_mut() {
                let Some(facts) = entry.session.session_facts else {
                    continue;
                };
                let new_end = lengths.session_end_ms(&facts);
                if new_end <= now {
                    to_end.push(sid.clone());
                } else if new_end < entry.session.expires_at_ms {
                    entry.session.expires_at_ms = new_end;
                }
            }
        }

        let mut evicted = Vec::new();
        for sid in to_end {
            if self.end_socket(&sid) {
                evicted.push(sid);
            }
        }
        evicted
    }

    /// Polls live sockets for due renewal notices (`SessionExpiring`, 60s before expiry)
    /// and hard expirations (`AuthenticationRequired` + room eviction).
    pub fn poll_due_events(&self) -> (Vec<String>, Vec<String>) {
        let now = self.clock.now_ms();
        let mut to_renew = Vec::new();
        let mut to_expire = Vec::new();

        {
            let mut live = self.live.lock();
            for (sid, entry) in live.iter_mut() {
                if entry.session.expires_at_ms <= now {
                    to_expire.push(sid.clone());
                } else if !entry.renewal_sent
                    && entry.session.expires_at_ms.saturating_sub(now) <= self.renewal_notice_ms
                {
                    entry.renewal_sent = true;
                    to_renew.push(sid.clone());
                }
            }
        }

        let mut evicted = Vec::new();
        for sid in to_expire {
            if self.end_socket(&sid) {
                evicted.push(sid);
            }
        }
        (to_renew, evicted)
    }

    /// Number of currently tracked live sessions.
    #[cfg(any(test, feature = "testkit"))]
    pub fn live_count(&self) -> usize {
        self.live.lock().len()
    }

    /// Number of ended-session entries currently retained in the LRU.
    #[cfg(any(test, feature = "testkit"))]
    pub fn ended_count(&self) -> usize {
        self.ended.lock().len()
    }

    fn remember_ended(&self, key: String, ended_at_ms: u64) {
        let next_seq = self.seq.fetch_add(1, Ordering::Relaxed);
        let mut guard = self.ended.lock();
        // The cap is at least 1, so a full memory always has an oldest entry.
        let oldest = (!guard.contains_key(&key) && guard.len() >= self.max_ended_entries)
            .then(|| oldest_key(&guard, |entry| entry.seq))
            .flatten();
        if let Some(oldest) = oldest {
            guard.remove(&oldest);
        }
        guard.insert(
            key,
            EndedSessionEntry {
                ended_at_ms,
                seq: next_seq,
            },
        );
    }

    fn get_live_ended(&self, key: &str, now_ms: u64) -> Option<EndedSessionEntry> {
        let mut guard = self.ended.lock();
        let entry = *guard.get(key)?;
        if now_ms.saturating_sub(entry.ended_at_ms) > self.ended_memory_ms {
            guard.remove(key);
            return None;
        }
        Some(entry)
    }
}

// ============================================================================
// 6. RealtimeJoinAccess
// ============================================================================

/// Coordinates handshake authentication, session-length clamping, ended-session checks,
/// and `JoinOutcome` decisions (`RealtimeJoinAccess.ts` parity).
#[derive(Debug)]
pub struct RealtimeJoinAccess {
    provider: Arc<dyn RealtimeAuthProvider>,
    sessions: Arc<RealtimeSessions>,
}

impl RealtimeJoinAccess {
    /// Creates a new `RealtimeJoinAccess` coordinator.
    pub fn new(provider: Arc<dyn RealtimeAuthProvider>, sessions: Arc<RealtimeSessions>) -> Self {
        Self { provider, sessions }
    }

    /// Authorizes a socket joining a project room (with optional model permission check).
    pub async fn authorize_join(
        &self,
        socket_id: &str,
        creds: &HandshakeCredentials,
        tenant_id: &str,
        model_name: Option<&str>,
    ) -> JoinOutcome {
        match self.join(socket_id, creds, tenant_id, model_name).await {
            Ok(_) => JoinOutcome::Joined,
            Err(refusal) => refusal.into(),
        }
    }

    /// Lets a socket join a project's rooms, as `authorize_join` decides, and answers the
    /// session it now hears with.
    pub(crate) async fn join(
        &self,
        socket_id: &str,
        creds: &HandshakeCredentials,
        tenant_id: &str,
        model_name: Option<&str>,
    ) -> Result<RealtimeSocketSession, JoinRefusal> {
        if self.sessions.has_ended(socket_id) {
            return Err(JoinRefusal::AuthenticationRequired);
        }

        let auth_result = self
            .provider
            .authenticate_join(creds, tenant_id, model_name)
            .await
            .map_err(JoinRefusal::failed)?;

        let (mut session, can_read_model) = match auth_result {
            HandshakeAuthResult::Allowed {
                session,
                can_read_model,
            } => (session, can_read_model),
            HandshakeAuthResult::AuthenticationRequired => {
                return Err(JoinRefusal::AuthenticationRequired)
            }
            HandshakeAuthResult::SsoRequired => return Err(JoinRefusal::SsoRequired),
            HandshakeAuthResult::NotAuthorized => return Err(JoinRefusal::NotAuthorized),
        };

        let now = self.sessions.now_ms();
        if session.expires_at_ms <= now {
            return Err(JoinRefusal::AuthenticationRequired);
        }

        // A session that says when it began ends under the server's lengths, the default
        // idle timeout when none are set; one that does not ends with its token.
        if let Some(facts) = session.session_facts {
            let lengths = self.provider.session_lengths().await;
            let lengths = lengths.map_err(JoinRefusal::failed)?.unwrap_or_default();
            session.expires_at_ms = session.expires_at_ms.min(lengths.session_end_ms(&facts));
            if session.expires_at_ms <= now {
                return Err(JoinRefusal::AuthenticationRequired);
            }
        }

        // The socket's session may have ended while the join was decided, or every session of
        // the person since its token was issued: read right before the session is kept, with
        // nothing awaited in between (`Realtime.admitToRoom`).
        if self.sessions.has_ended(socket_id)
            || self.sessions.was_ended(
                &session.user_id,
                session.session_id.as_deref(),
                session.issued_at_ms,
            )
        {
            return Err(JoinRefusal::AuthenticationRequired);
        }

        if !can_read_model {
            return Err(JoinRefusal::NotAuthorized);
        }

        self.sessions.begin(socket_id, session.clone());
        Ok(session)
    }
}

/// Why a join was refused (`RealtimeJoinRefusal`), or that a lookup it needed failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum JoinRefusal {
    /// No session to hear with: none, an expired or ended one, or a blocked user's.
    AuthenticationRequired,
    /// The project requires an SSO sign-in the handshake does not carry.
    SsoRequired,
    /// A session without access to the project or the model.
    NotAuthorized,
    /// A lookup the decision needed failed.
    Failed,
}

impl JoinRefusal {
    fn failed(_: AuthProviderError) -> Self {
        Self::Failed
    }
}

impl From<JoinRefusal> for JoinOutcome {
    fn from(refusal: JoinRefusal) -> Self {
        match refusal {
            JoinRefusal::AuthenticationRequired => Self::AuthenticationRequired,
            JoinRefusal::SsoRequired => Self::SsoRequired,
            JoinRefusal::NotAuthorized => Self::NotAuthorized,
            JoinRefusal::Failed => Self::Failed,
        }
    }
}

// ============================================================================
// 7. RealtimeAccessChanges (every kind, chunked <=500)
// ============================================================================

/// The cross-replica access-change event kinds: the 8 of `RealtimeAccessChanges.ts`, and one
/// for when anything may have changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum AccessChange {
    /// Team membership or permissions changed for a user and/or project.
    #[serde(rename_all = "camelCase")]
    PermissionsChanged {
        /// Affected user UUID (`None` means every member of `project_id`).
        #[serde(skip_serializing_if = "Option::is_none")]
        user_id: Option<String>,
        /// Affected project UUID (`None` means every project of `user_id`).
        #[serde(skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
    },
    /// User blocked/unblocked or master-admin flag changed.
    #[serde(rename_all = "camelCase")]
    AccountChanged {
        /// Affected user UUID.
        user_id: String,
    },
    /// Sessions revoked/signed out or all sessions of a user ended (chunked `<= 500`).
    #[serde(rename_all = "camelCase")]
    SessionsEnded {
        /// Affected user UUID (ends all sessions of this user).
        #[serde(skip_serializing_if = "Option::is_none")]
        user_id: Option<String>,
        /// Specific session UUIDs ended.
        #[serde(skip_serializing_if = "Option::is_none")]
        session_ids: Option<Vec<String>>,
    },
    /// Project or global SSO sign-in rules changed.
    #[serde(rename_all = "camelCase")]
    SignInRulesChanged {
        /// Project UUID, or `None` for global instance-wide rules.
        #[serde(skip_serializing_if = "Option::is_none")]
        project_id: Option<String>,
    },
    /// Master admin blocked or unblocked a project.
    #[serde(rename_all = "camelCase")]
    ProjectBlockChanged {
        /// Affected project UUID.
        project_id: String,
    },
    /// Master admin updated server session-length settings.
    SessionLengthsChanged,
    /// Product usage changed in a project (triggers `{}` emit to `{tenantId}-ProjectUsage`).
    #[serde(rename_all = "camelCase")]
    ProjectUsageChanged {
        /// Affected project UUID.
        project_id: String,
    },
    /// Instance-wide master API key was rotated, hashed, or toggled.
    MasterApiKeyChanged,
    /// Anything may have changed, for everybody: a backup was restored, or messages were missed.
    AllAccessChanged,
}

impl From<&AccessChange> for ou_db_pg::AccessChange {
    fn from(change: &AccessChange) -> Self {
        match change.clone() {
            AccessChange::PermissionsChanged {
                user_id,
                project_id,
            } => Self::PermissionsChanged {
                user_id,
                project_id,
            },
            AccessChange::AccountChanged { user_id } => Self::AccountChanged { user_id },
            AccessChange::SessionsEnded {
                user_id,
                session_ids,
            } => Self::SessionsEnded {
                user_id,
                session_ids,
            },
            AccessChange::SignInRulesChanged { project_id } => {
                Self::SignInRulesChanged { project_id }
            }
            AccessChange::ProjectBlockChanged { project_id } => {
                Self::ProjectBlockChanged { project_id }
            }
            AccessChange::SessionLengthsChanged => Self::SessionLengthsChanged,
            AccessChange::ProjectUsageChanged { project_id } => {
                Self::ProjectUsageChanged { project_id }
            }
            AccessChange::MasterApiKeyChanged => Self::MasterApiKeyChanged,
            AccessChange::AllAccessChanged => Self::AllAccessChanged,
        }
    }
}

/// Wire envelope published on `oneuptime:realtime:access-changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccessChangeEnvelope {
    /// Originating node ID so the sender does not double-apply its own publication.
    pub origin: String,
    /// Access-change payload.
    pub change: AccessChange,
}

impl AccessChange {
    /// Splits `SessionsEnded` containing more than `MAX_SESSIONS_PER_MESSAGE` (500)
    /// session IDs into bounded chunks; all other variants return a 1-element `Vec`.
    pub fn split_for_publish(self) -> Vec<Self> {
        match self {
            Self::SessionsEnded {
                user_id,
                session_ids: Some(ids),
            } if ids.len() > MAX_SESSIONS_PER_MESSAGE => ids
                .chunks(MAX_SESSIONS_PER_MESSAGE)
                .map(|chunk| Self::SessionsEnded {
                    user_id: user_id.clone(),
                    session_ids: Some(chunk.to_vec()),
                })
                .collect(),
            other => vec![other],
        }
    }

    /// Validates that required UUID fields are present and well-formed
    /// (`RealtimeAccessChanges.validate` parity).
    pub fn is_valid(&self) -> bool {
        let is_uuid = crate::rooms::is_object_id;
        let opt_uuid = |opt: &Option<String>| opt.as_deref().is_none_or(is_uuid);

        match self {
            Self::PermissionsChanged {
                user_id,
                project_id,
            } => {
                (user_id.is_some() || project_id.is_some())
                    && opt_uuid(user_id)
                    && opt_uuid(project_id)
            }
            Self::AccountChanged { user_id } => is_uuid(user_id),
            Self::SessionsEnded {
                user_id,
                session_ids,
            } => {
                (user_id.is_some() || session_ids.is_some())
                    && opt_uuid(user_id)
                    && session_ids
                        .as_ref()
                        .is_none_or(|ids| ids.iter().all(|id| is_uuid(id)))
            }
            Self::SignInRulesChanged { project_id } => opt_uuid(project_id),
            Self::ProjectBlockChanged { project_id } | Self::ProjectUsageChanged { project_id } => {
                is_uuid(project_id)
            }
            Self::SessionLengthsChanged | Self::MasterApiKeyChanged | Self::AllAccessChanged => {
                true
            }
        }
    }
}
