//! Confirm it's you before you change how you sign in (Node's
//! `Utils/Reauthentication`, #10155, and `Types/Accounts/Reauthentication`).
//!
//! - [`confirm`]: a confirmation, checked as a sign-in checks it - the
//!   password with the second step two-factor authentication asks for, or a
//!   passkey whose signature over the challenge its session was given checks
//!   out - rate limited per person and client
//!   (`IdentityRateLimitBucket::Reauthentication`) and counted for its
//!   session: the `REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT`th wrong
//!   attempt ends that session (`CoreStore::revoke_live_session`), never
//!   anybody else's sign-in.
//! - [`assert_confirmed`]: the check every change to how somebody signs in
//!   asks first, before it writes, counts or spends anything.
//! - [`status`] and [`webauthn_options`]: what the prompt reads.
//!
//! A confirmation is kept for its session, never for the account, for
//! `REAUTHENTICATION_WINDOW_IN_MINUTES`, where Node keeps it: in the
//! [`ReauthenticationStore`] (Valkey). It fails closed: with the store
//! unreachable nothing is confirmed. An account with neither a password nor a
//! passkey confirms by signing in again, which its session's own record says.

use crate::account_emails::{tell_owner_of_backup_code_used, tell_owner_of_signed_out_session};
use crate::state::{CoreDomainState, PasswordRehash, UserRecord};
use crate::users::{iso_millis, require_user};
use crate::{DomainError, REFUSAL_CODE_FIELD};
use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use ou_auth::authenticator_codes::{use_authenticator_code, EnteredCode, USED_CODE_MESSAGE};
use ou_auth::crypto_tokens::{
    hash_backup_code, normalize_backup_code, MasterAdminTwoFactorRequirement, PasswordHash,
    TwoFactorRequirementAccount,
};
use ou_auth::passkeys::{RelyingPartyConfig, StoredWebAuthnCredential};
use ou_auth::reauthentication::{
    generate_webauthn_options, verify_webauthn_assertion, ReauthenticationWebAuthnKind,
    KIND_REQUIRED_MESSAGE, NO_PASSKEY_MESSAGE,
};
use ou_auth::request_origin::{
    read_session_sign_in, RequestOrigin, SessionSignIn, SessionSignInAgain, SignInMethod,
};
use ou_auth::AuthError;
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError};
use ou_db_pg::InteractionProps;
#[cfg(any(test, feature = "testkit"))]
use ou_security::Clock;
use ou_security::{IdentityRateLimitBucket, RateLimitDecision};
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
#[cfg(any(test, feature = "testkit"))]
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// How long a confirmation lasts (`REAUTHENTICATION_WINDOW_IN_MINUTES`).
pub const REAUTHENTICATION_WINDOW_IN_MINUTES: i64 = 10;

/// Wrong attempts in one session before the next ends it
/// (`REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT`).
pub const REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT: u64 = 5;

/// The code of the refusal of a change that waits for a confirmation
/// (`REAUTHENTICATION_REQUIRED_REFUSAL_CODE`).
pub const REAUTHENTICATION_REQUIRED_REFUSAL_CODE: &str = "reauthentication_required";

/// The field that says what the refused change was for
/// (`REAUTHENTICATION_PURPOSE_FIELD`).
pub const REAUTHENTICATION_PURPOSE_FIELD: &str = "reauthenticationPurpose";

/// `REAUTHENTICATION_MESSAGES.passwordRequired`.
pub const PASSWORD_REQUIRED_MESSAGE: &str = "Enter your password to confirm it's you.";
/// `REAUTHENTICATION_MESSAGES.secondStepRequired`.
pub const SECOND_STEP_REQUIRED_MESSAGE: &str = "Two-factor authentication is on, so also enter a code from your authenticator app, or use your security key or a backup code.";
/// `REAUTHENTICATION_MESSAGES.wrongPassword`.
pub const WRONG_PASSWORD_MESSAGE: &str = "That password is not right. Check it and try again.";
/// `REAUTHENTICATION_MESSAGES.wrongCode`.
pub const WRONG_CODE_MESSAGE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now.";
/// `REAUTHENTICATION_MESSAGES.wrongBackupCode`.
pub const WRONG_BACKUP_CODE_MESSAGE: &str =
    "That backup code is not right, or it was already used. Each backup code works once.";
/// `REAUTHENTICATION_MESSAGES.noPassword`.
pub const NO_PASSWORD_MESSAGE: &str =
    "Your account has no password, so confirm it's you with your passkey.";
/// `REAUTHENTICATION_MESSAGES.signInAgain`.
pub const SIGN_IN_AGAIN_MESSAGE: &str =
    "You sign in without a password, so sign in again to confirm it's you.";
/// `REAUTHENTICATION_MESSAGES.signedOut`.
pub const SIGNED_OUT_MESSAGE: &str = "You were signed out after too many wrong attempts to confirm it's you. Sign in again to continue.";
/// `REAUTHENTICATION_MESSAGES.tooManyAttempts`.
pub const TOO_MANY_ATTEMPTS_MESSAGE: &str =
    "Too many attempts to confirm it's you. Try again in a few minutes.";
/// `REAUTHENTICATION_MESSAGES.unavailable`.
pub const UNAVAILABLE_MESSAGE: &str =
    "We could not confirm it's you right now. Try again in a minute.";
/// What a key's prompt answers while its challenge cannot be kept or read
/// (Node's `DatabaseNotConnectedException` from `UserWebAuthnService`).
pub const CHALLENGE_STORE_UNAVAILABLE_MESSAGE: &str = "Passkey challenge store is unavailable";

/// Where a session's confirmation is kept, and how many of its attempts failed.
const CONFIRMED_KEY_PREFIX: &str = "reauthentication:confirmed:";
const ATTEMPTS_KEY_PREFIX: &str = "reauthentication:attempts:";

/// How long a session's attempts are counted for: as long as a session can
/// go unused before it ends (its refresh token's 30 days).
const ATTEMPTS_KEPT_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

const WINDOW_MS: i64 = REAUTHENTICATION_WINDOW_IN_MINUTES * 60 * 1000;

/// What a confirmation is for (`ReauthenticationPurpose`), which a refusal
/// names so the prompt says what the person is about to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReauthenticationPurpose {
    /// A change to how the person themself signs in.
    OwnSignIn,
    /// A master admin's change to how someone else signs in, or to the
    /// server's own keys (`MasterAdminAuthorization.assertSessionConfirmed`).
    AdminChange,
}

impl ReauthenticationPurpose {
    /// The name Node writes it with.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OwnSignIn => "OwnSignIn",
            Self::AdminChange => "AdminChange",
        }
    }

    /// `REAUTHENTICATION_REQUIRED_MESSAGES`.
    pub const fn required_message(self) -> &'static str {
        match self {
            Self::OwnSignIn => {
                "Confirm it's you before you change how you sign in, then try again."
            }
            Self::AdminChange => "Confirm it's you before you make this change, then try again.",
        }
    }

    /// `REAUTHENTICATION_NOT_FROM_A_SESSION_MESSAGES`.
    pub const fn not_from_a_session_message(self) -> &'static str {
        match self {
            Self::OwnSignIn => "How you sign in can only be changed from a session you signed in to, after you confirm it's you.",
            Self::AdminChange => "This change can only be made from a session you signed in to, after you confirm it's you. An API key cannot make it.",
        }
    }
}

// ============================================================================
// Where confirmations and attempts are kept
// ============================================================================

/// What Node keeps in Valkey for Confirm it's you: a session's confirmation
/// at `reauthentication:confirmed:<sessionId>` and its attempts at
/// `reauthentication:attempts:<sessionId>`. Any call may fail, as Valkey may
/// be unreachable; what a failure means is the caller's to say.
#[async_trait]
pub trait ReauthenticationStore: Send + Sync + std::fmt::Debug {
    /// The value at `key`, if any (`GET`).
    async fn get(&self, key: &str) -> Result<Option<String>, DomainError>;
    /// Keeps `value` at `key` for `ttl` (`SET ... EX`).
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), DomainError>;
    /// One more at `key`, whose expiry the first sets to `ttl` from then
    /// (`INCR`, and `EXPIRE` when it answered 1): the count.
    async fn increment(&self, key: &str, ttl: Duration) -> Result<u64, DomainError>;
    /// Forgets `key` (`DEL`).
    async fn delete(&self, key: &str) -> Result<(), DomainError>;
}

/// A [`ReauthenticationStore`] in this process, its expiries read off `clock` (for tests).
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug)]
pub struct InMemoryReauthenticationStore {
    clock: Arc<dyn Clock>,
    entries: Mutex<HashMap<String, (String, u64)>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryReauthenticationStore {
    /// An empty store whose entries expire by `clock`.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            clock,
            entries: Mutex::new(HashMap::new()),
        }
    }

    fn live(&self, entries: &mut HashMap<String, (String, u64)>, key: &str) -> Option<String> {
        let now = self.clock.now_ms();
        entries.retain(|_, (_, expires_at)| *expires_at > now);
        entries.get(key).map(|(value, _)| value.clone())
    }

    fn expiry(&self, ttl: Duration) -> u64 {
        let ttl_ms = u64::try_from(ttl.as_millis()).unwrap_or(u64::MAX);
        self.clock.now_ms().saturating_add(ttl_ms)
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl ReauthenticationStore for InMemoryReauthenticationStore {
    async fn get(&self, key: &str) -> Result<Option<String>, DomainError> {
        Ok(self.live(&mut self.entries.lock(), key))
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), DomainError> {
        let expires_at = self.expiry(ttl);
        self.entries
            .lock()
            .insert(key.to_string(), (value, expires_at));
        Ok(())
    }

    async fn increment(&self, key: &str, ttl: Duration) -> Result<u64, DomainError> {
        let mut entries = self.entries.lock();
        let (count, expires_at) = match self.live(&mut entries, key) {
            Some(value) => {
                let count = value.parse::<u64>().map_err(not_an_integer)?;
                (count + 1, entries.get(key).map_or(0, |(_, at)| *at))
            }
            None => (1, self.expiry(ttl)),
        };
        entries.insert(key.to_string(), (count.to_string(), expires_at));
        Ok(count)
    }

    async fn delete(&self, key: &str) -> Result<(), DomainError> {
        self.entries.lock().remove(key);
        Ok(())
    }
}

/// A [`ReauthenticationStore`] over the cache Node keeps confirmations and
/// attempts in: Valkey with `VALKEY_HOST` (`ou_cache::ValkeyCacheBackend`,
/// whose keys and values these are, so a confirmation either release kept is
/// read by the other), else this process's cache. Counts use
/// [`AtomicCacheBackend::increment_with_expiry`] (`INCRBY` + fixed-window
/// `PEXPIRE` on first creation only), so concurrent attempts are counted
/// atomically and subsequent failures never extend the window.
pub struct CacheReauthenticationStore {
    cache: Arc<dyn CacheBackend>,
    atomic: Arc<dyn AtomicCacheBackend>,
}

impl std::fmt::Debug for CacheReauthenticationStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CacheReauthenticationStore")
            .finish_non_exhaustive()
    }
}

impl CacheReauthenticationStore {
    /// The store over `cache`, using its atomic fixed-window increment
    /// (`ValkeyCacheBackend`, `LocalCacheBackend`, or `AppCache`).
    pub fn new<C>(cache: Arc<C>) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        Self {
            cache: Arc::clone(&cache) as Arc<dyn CacheBackend>,
            atomic: cache,
        }
    }

    /// The store over separate [`CacheBackend`] and [`AtomicCacheBackend`]
    /// trait objects.
    pub fn from_parts(cache: Arc<dyn CacheBackend>, atomic: Arc<dyn AtomicCacheBackend>) -> Self {
        Self { cache, atomic }
    }
}

/// A cache that could not be read or written, as the caller hears of it.
fn cache_failed(err: CacheError) -> DomainError {
    const NOT_INT: &str = "ERR value is not an integer or out of range";
    let text = err.to_string();
    if text.contains(NOT_INT) {
        return DomainError::ServiceUnavailable(NOT_INT.to_string());
    }
    DomainError::ServiceUnavailable(text)
}

#[async_trait]
impl ReauthenticationStore for CacheReauthenticationStore {
    async fn get(&self, key: &str) -> Result<Option<String>, DomainError> {
        self.cache.get(key).await.map_err(cache_failed)
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), DomainError> {
        self.cache.set(key, value, ttl).await.map_err(cache_failed)
    }

    async fn increment(&self, key: &str, ttl: Duration) -> Result<u64, DomainError> {
        self.atomic
            .increment_with_expiry(key, ttl)
            .await
            .map_err(cache_failed)
    }

    async fn delete(&self, key: &str) -> Result<(), DomainError> {
        self.cache.delete(key).await.map_err(cache_failed)
    }
}

/// Valkey's refusal to count a value that is not a count.
#[cfg(any(test, feature = "testkit"))]
fn not_an_integer(_: std::num::ParseIntError) -> DomainError {
    DomainError::ServiceUnavailable("ERR value is not an integer or out of range".to_string())
}

// ============================================================================
// Sessions and what an account confirms with
// ============================================================================

/// The session a change is asked for in, and its person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    pub(crate) user_id: String,
    pub(crate) session_id: String,
}

/// The session a request was made in and its person, or the refusal that
/// says a change like this needs one (Node's `getSessionOf`): an API key, an
/// MCP client and a workflow have no session, and change nobody's sign-in.
pub(crate) fn session_of(
    props: &InteractionProps,
    purpose: ReauthenticationPurpose,
) -> Result<Session, DomainError> {
    let (Some(user_id), Some(session_id)) = (&props.user_id, &props.session_id) else {
        return Err(DomainError::BadData(
            purpose.not_from_a_session_message().to_string(),
        ));
    };
    Ok(Session {
        user_id: user_id.clone(),
        session_id: session_id.clone(),
    })
}

/// The second step two-factor authentication asks for, by what is set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SecondStep {
    authenticator_app: bool,
    security_key: bool,
    backup_code: bool,
}

/// What an account confirms it's its owner's with (Node's `getMethods`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Methods {
    password: bool,
    second_step: Option<SecondStep>,
    passkey: bool,
    sign_in_again: bool,
}

/// What `user` confirms with, read now: its password, with the second step
/// while two-factor authentication is on (its own, or the server's for the
/// master admin it is) and set up; a passkey (a verified key not registered
/// as a second step only); or, with neither, a new sign-in. A password
/// OneUptime generated, which nobody was given, is no password.
pub(crate) async fn methods_of(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<Methods, DomainError> {
    let password = user.password_hash.is_some() && !user.is_password_generated;
    let apps = user
        .totp_authenticators
        .iter()
        .filter(|app| app.is_verified)
        .count();
    let keys = verified_keys(user);
    let passkey = keys.iter().any(StoredWebAuthnCredential::may_be_passkey);
    let asks_for_a_second_step = password
        && apps + keys.len() > 0
        && two_factor_is_required_of(state, two_factor_account(user)).await?;
    Ok(Methods {
        password,
        second_step: asks_for_a_second_step.then_some(SecondStep {
            authenticator_app: apps > 0,
            security_key: !keys.is_empty(),
            backup_code: !user.backup_code_hashes.is_empty(),
        }),
        passkey,
        sign_in_again: !password && !passkey,
    })
}

/// What `MasterAdminTwoFactorRequirement` reads of `user`.
pub(crate) const fn two_factor_account(user: &UserRecord) -> TwoFactorRequirementAccount {
    TwoFactorRequirementAccount {
        is_master_admin: user.is_master_admin,
        enable_two_factor_auth: user.enable_two_factor_auth,
        is_password_generated: user.is_password_generated,
    }
}

/// Node's `MasterAdminTwoFactorRequirement.isRequiredOf`: on for the
/// account, or the server's requirement of the master admin it is, read
/// from `GlobalConfig` now and only for an account it would cover. A read
/// that fails is said so, as Node throws: the caller is refused rather than
/// told it is not required.
pub(crate) async fn two_factor_is_required_of(
    state: &CoreDomainState,
    account: TwoFactorRequirementAccount,
) -> Result<bool, DomainError> {
    if account.enable_two_factor_auth {
        return Ok(true);
    }
    if !MasterAdminTwoFactorRequirement::is_covered(account) {
        return Ok(false);
    }
    let config = state.store.get_global_config().await?;
    Ok(config.require_two_factor_auth_for_master_admins)
}

/// `user`'s verified keys, as the passkey checks read them.
fn verified_keys(user: &UserRecord) -> Vec<StoredWebAuthnCredential> {
    user.webauthn_credentials
        .iter()
        .filter(|key| key.is_verified)
        .map(|key| StoredWebAuthnCredential {
            id: key.id.clone(),
            user_id: user.id.clone(),
            credential_id: key.credential_id.clone(),
            public_key_cose_b64: STANDARD
                .decode(&key.public_key)
                .map(|cose| URL_SAFE_NO_PAD.encode(cose))
                .unwrap_or_default(),
            counter: key.counter,
            is_passkey: key.is_passkey,
            name: key.name.clone(),
            transports: key.transports.clone(),
        })
        .collect()
}

fn methods_json(methods: &Methods) -> Value {
    json!({
        "password": methods.password,
        "secondStep": methods.second_step.map(|step| json!({
            "authenticatorApp": step.authenticator_app,
            "securityKey": step.security_key,
            "backupCode": step.backup_code,
        })),
        "passkey": methods.passkey,
        "signInAgain": methods.sign_in_again,
    })
}

// ============================================================================
// The check, the status and the prompt
// ============================================================================

/// THE CHECK (Node's `assertConfirmed`): refuses a change unless the
/// session it comes from has confirmed it's its person's in the window,
/// with the refusal whose code a client acts on. A request's props are never
/// root here: every caller is a request.
pub(crate) async fn assert_confirmed(
    state: &CoreDomainState,
    props: &InteractionProps,
    purpose: ReauthenticationPurpose,
) -> Result<(), DomainError> {
    let session = session_of(props, purpose)?;
    if confirmed_until(state, &session, None).await?.is_some() {
        return Ok(());
    }
    let details = [
        (REFUSAL_CODE_FIELD, REAUTHENTICATION_REQUIRED_REFUSAL_CODE),
        (REAUTHENTICATION_PURPOSE_FIELD, purpose.as_str()),
    ];
    Err(DomainError::Refused {
        message: purpose.required_message().to_string(),
        details: details
            .into_iter()
            .map(|(field, value)| (field.to_string(), Value::from(value)))
            .collect(),
    })
}

/// A master admin's change waits until their own session confirmed it's
/// theirs (Node's `MasterAdminAuthorization.assertSessionConfirmed`):
/// whoever held their session - a laptop left unlocked, a stolen cookie -
/// could otherwise hand anybody's account, or the server's keys, to whoever
/// asks.
pub(crate) async fn assert_session_confirmed(
    state: &CoreDomainState,
    props: &InteractionProps,
) -> Result<(), DomainError> {
    assert_confirmed(state, props, ReauthenticationPurpose::AdminChange).await
}

/// [`assert_session_confirmed`] for a master admin's request a route
/// outside this crate serves: OneUptime Health's fixes (`ou-admin`, Node's
/// `AdminHealthActions` calling `MasterAdminAuthorization.
/// assertSessionConfirmed`). `user_id` and `session_id` are the session's
/// own, as its access token names them; a request with no session is
/// refused with what to do.
pub async fn assert_admin_session_confirmed(
    state: &CoreDomainState,
    user_id: Option<&str>,
    session_id: Option<&str>,
) -> Result<(), DomainError> {
    let props = InteractionProps {
        is_master_admin: true,
        user_id: user_id.map(str::to_string),
        session_id: session_id.map(str::to_string),
        ..InteractionProps::default()
    };
    assert_session_confirmed(state, &props).await
}

/// Live session metadata read from Postgres (`UserSession`) for Sign In Again
/// reauthentication (`getSignInConfirmedUntil` / `getSignInAgain`).
struct LiveSessionRow {
    created_at_ms: i64,
    sign_in: Option<SessionSignIn>,
}

async fn read_live_session_row(
    state: &CoreDomainState,
    session: &Session,
) -> Result<Option<LiveSessionRow>, DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        return Ok(None);
    };
    let (Ok(sess_uuid), Ok(user_uuid)) = (
        uuid::Uuid::parse_str(&session.session_id),
        uuid::Uuid::parse_str(&session.user_id),
    ) else {
        return Ok(None);
    };
    let row: Option<(chrono::DateTime<chrono::Utc>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "createdAt", "additionalInfo"
           FROM "UserSession"
           WHERE _id = $1 AND "userId" = $2 AND "isRevoked" = false AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(sess_uuid)
    .bind(user_uuid)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(format!("read UserSession for reauthentication: {e}")))?;
    Ok(row.map(|(created_at, info)| LiveSessionRow {
        created_at_ms: created_at.timestamp_millis(),
        sign_in: read_session_sign_in(info.as_ref()),
    }))
}

fn sign_in_confirmed_until_from_row(row: &LiveSessionRow, now_ms: i64) -> Option<i64> {
    let sign_in = row.sign_in.as_ref()?;
    let confirmed_at = match &sign_in.sign_in_again {
        Some(SessionSignInAgain::Confirmed { reauthenticated_at }) => {
            Some(reauthenticated_at.timestamp_millis())
        }
        Some(SessionSignInAgain::Refused { .. }) => None,
        None if sign_in.method == SignInMethod::SignInLink => Some(row.created_at_ms),
        None => None,
    }?;
    let until = confirmed_at.saturating_add(WINDOW_MS);
    (until > now_ms).then_some(until)
}

fn is_provider_sign_in_method(method: SignInMethod) -> bool {
    matches!(
        method,
        SignInMethod::Google
            | SignInMethod::Microsoft
            | SignInMethod::Saml
            | SignInMethod::OpenIdConnect
            | SignInMethod::Vercel
    )
}

fn sign_in_again_route(
    sign_in: Option<&SessionSignIn>,
) -> (Option<String>, &'static str, Option<String>) {
    let Some(sign_in) = sign_in else {
        return (None, "SignInPage", None);
    };
    match sign_in.method {
        SignInMethod::Google => (
            Some("/google/sign-in".to_string()),
            "Google",
            Some("Google".to_string()),
        ),
        SignInMethod::Microsoft => (
            Some("/microsoft/sign-in".to_string()),
            "Microsoft",
            Some("Microsoft".to_string()),
        ),
        SignInMethod::Vercel => (None, "Vercel", Some("Vercel".to_string())),
        SignInMethod::Saml => {
            let Some(provider_id) = sign_in.sso_provider_id.as_deref() else {
                return (None, "SignInPage", None);
            };
            let route = match sign_in.sso_project_id.as_deref() {
                Some(project_id) => format!("/sso/{project_id}/{provider_id}"),
                None => format!("/global-sso/{provider_id}"),
            };
            (
                Some(route),
                "SingleSignOn",
                sign_in.sso_provider_name.clone(),
            )
        }
        SignInMethod::OpenIdConnect => {
            let Some(provider_id) = sign_in.sso_provider_id.as_deref() else {
                return (None, "SignInPage", None);
            };
            let route = match sign_in.sso_project_id.as_deref() {
                Some(project_id) => format!("/oidc/{project_id}/{provider_id}"),
                None => format!("/global-oidc/{provider_id}"),
            };
            (
                Some(route),
                "SingleSignOn",
                sign_in.sso_provider_name.clone(),
            )
        }
        SignInMethod::Password | SignInMethod::SignInLink | SignInMethod::Passkey => {
            (None, "SignInPage", None)
        }
    }
}

/// Until when (epoch ms) the session is confirmed, or `None` (Node's
/// `getConfirmedUntil`), with what the account confirms with when it is
/// known. A confirmation that cannot be read is unknown: the answer is then
/// 503 for an account that could have confirmed in place.
async fn confirmed_until(
    state: &CoreDomainState,
    session: &Session,
    known: Option<Methods>,
) -> Result<Option<i64>, DomainError> {
    let key = confirmed_key(session);
    let (kept, is_unknown) = match state.reauthentication.get(&key).await {
        Ok(value) => (value, false),
        Err(_) => (None, true),
    };
    let now = state.now_ms();
    let kept_until = kept
        .and_then(|value| confirmed_at(&value, &session.user_id))
        .map(|at| at.saturating_add(WINDOW_MS))
        .filter(|until| *until > now);
    // Confirmed: the check needs nothing more, and reads nothing more.
    if kept_until.is_some() && known.is_none() {
        return Ok(kept_until);
    }
    let methods = match known {
        Some(methods) => methods,
        None => methods_of(state, &require_user(state, &session.user_id).await?).await?,
    };
    let signed_in_until = if methods.sign_in_again {
        read_live_session_row(state, session)
            .await?
            .and_then(|row| sign_in_confirmed_until_from_row(&row, now))
    } else {
        None
    };
    if kept_until.is_none() && signed_in_until.is_none() && is_unknown && !methods.sign_in_again {
        return Err(DomainError::ServiceUnavailable(
            UNAVAILABLE_MESSAGE.to_string(),
        ));
    }
    Ok(match (kept_until, signed_in_until) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    })
}

/// When a kept confirmation was made, if it is one, of `user_id`'s.
fn confirmed_at(value: &str, user_id: &str) -> Option<i64> {
    let kept: Value = serde_json::from_str(value).ok()?;
    let at = kept["confirmedAt"].as_f64()?;
    let theirs = kept["userId"]
        .as_str()
        .is_some_and(|kept_user| kept_user.eq_ignore_ascii_case(user_id));
    theirs.then_some(at as i64)
}

/// Where the session stands, for the prompt (Node's `getStatus`, written
/// out by `reauthenticationStatusToJSON`).
pub(crate) async fn status(
    state: &CoreDomainState,
    session: &Session,
) -> Result<Value, DomainError> {
    let user = require_user(state, &session.user_id).await?;
    let methods = methods_of(state, &user).await?;
    let until = confirmed_until(state, session, Some(methods)).await?;
    let session_row = if methods.sign_in_again || methods.password {
        read_live_session_row(state, session).await?
    } else {
        None
    };
    let sign_in = session_row.as_ref().and_then(|r| r.sign_in.as_ref());
    let sign_in_again = if methods.sign_in_again {
        let config = state.store.get_global_config().await?;
        let (route, provider, provider_name) = sign_in_again_route(sign_in);
        let refusal = sign_in.and_then(|s| match &s.sign_in_again {
            Some(SessionSignInAgain::Refused { refusal }) => Some(refusal.as_str()),
            _ => None,
        });
        json!({
            "route": route,
            "provider": provider,
            "providerName": provider_name,
            "refusal": refusal,
            "canUseSignInLink": !config.require_sso_for_login && !config.disable_magic_link_login,
        })
    } else {
        Value::Null
    };
    let signed_in_with_provider =
        methods.password && sign_in.is_some_and(|s| is_provider_sign_in_method(s.method));
    let mut body = json!({
        "isConfirmed": until.is_some(),
        "confirmedUntil": until.and_then(iso_millis),
        "windowInMinutes": REAUTHENTICATION_WINDOW_IN_MINUTES,
        "methods": methods_json(&methods),
        "signInAgain": sign_in_again,
    });
    if signed_in_with_provider {
        if let Some(map) = body.as_object_mut() {
            map.insert("signedInWithProvider".to_string(), Value::Bool(true));
        }
    }
    Ok(body)
}

/// What a confirmation is checked with, as the request's body names it.
#[derive(Clone, Default)]
pub(crate) struct Proof {
    password: Option<String>,
    code: Option<String>,
    backup_code: Option<String>,
    security_key_credential: Option<Value>,
    passkey_credential: Option<Value>,
}

impl std::fmt::Debug for Proof {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Proof")
            .field("password", &self.password.as_ref().map(|_| "[REDACTED]"))
            .field("code", &self.code.as_ref().map(|_| "[REDACTED]"))
            .field(
                "backup_code",
                &self.backup_code.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "security_key_credential",
                &self.security_key_credential.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "passkey_credential",
                &self.passkey_credential.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

impl Proof {
    /// The proof in a body (`REAUTHENTICATION_FIELDS`): its text fields when
    /// they are text, and a key's answer when it is anything but falsy.
    pub(crate) fn from_body(body: &Map<String, Value>) -> Self {
        let text = |field: &str| body.get(field).and_then(Value::as_str).map(str::to_string);
        let answer = |field: &str| body.get(field).filter(|value| !is_falsy(value)).cloned();
        Self {
            password: text("password"),
            code: text("code"),
            backup_code: text("backupCode"),
            security_key_credential: answer("securityKeyCredential"),
            passkey_credential: answer("passkeyCredential"),
        }
    }
}

/// JavaScript's falsiness, for the values a JSON body holds.
fn is_falsy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => true,
        Value::Number(number) => number.as_f64() == Some(0.0),
        Value::String(text) => text.is_empty(),
        _ => false,
    }
}

/// How a proof is checked once its shape is right.
enum ProofKind<'a> {
    Passkey(&'a Value),
    Password,
}

/// A CONFIRMATION (Node's `confirm`), checked as a sign-in checks it, in
/// this order: the person's attempts from this client; the proof's shape
/// against what the account confirms with, which checks no secret and is not
/// counted; the session's attempts, counted before the proof is checked (a
/// session past its allowance ends); the proof. Right: the session is
/// confirmed for the window and its attempts are forgotten. Wrong: what was
/// wrong is said, and the attempt that reaches the allowance ends the
/// session. Returns until when it is confirmed (epoch ms). `origin` is where
/// the request came from, for the email about a backup code it spends or a
/// session it ends.
pub(crate) async fn confirm(
    state: &Arc<CoreDomainState>,
    session: &Session,
    proof: &Proof,
    client_ip: &str,
    origin: &RequestOrigin,
) -> Result<i64, DomainError> {
    assert_within_rate_limit(state, session, client_ip).await?;
    let user = require_user(state, &session.user_id).await?;
    let methods = methods_of(state, &user).await?;
    let kind = proof_kind(&methods, proof)?;
    let attempts_key = attempts_key(session);
    let attempt = state
        .reauthentication
        .increment(&attempts_key, ATTEMPTS_KEPT_FOR)
        .await
        .map_err(unavailable)?;
    if attempt > REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT {
        return Err(end_session(state, session, &user, origin).await?);
    }
    let checked = check_proof(state, session, &user, &methods, kind, proof, origin);
    if let Some(wrong) = checked.await? {
        if attempt >= REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT {
            return Err(end_session(state, session, &user, origin).await?);
        }
        return Err(DomainError::BadData(wrong));
    }
    let confirmed_at = state.now_ms();
    let kept = json!({
        "userId": session.user_id.to_ascii_lowercase(),
        "confirmedAt": confirmed_at,
    });
    let window = Duration::from_secs(REAUTHENTICATION_WINDOW_IN_MINUTES.unsigned_abs() * 60);
    state
        .reauthentication
        .set(&confirmed_key(session), kept.to_string(), window)
        .await
        .map_err(unavailable)?;
    forget_attempts(state, session).await;
    Ok(confirmed_at.saturating_add(WINDOW_MS))
}

/// The options for a key's prompt (Node's `getWebAuthnOptions`), on a
/// confirmation's terms: counted for the person and client, and a key of
/// the kind asked only where the account has one.
pub(crate) async fn webauthn_options(
    state: &CoreDomainState,
    session: &Session,
    kind: Option<&Value>,
    client_ip: &str,
) -> Result<Value, DomainError> {
    let kind = kind
        .and_then(ReauthenticationWebAuthnKind::from_wire)
        .ok_or(DomainError::BadData(KIND_REQUIRED_MESSAGE.to_string()))?;
    assert_within_rate_limit(state, session, client_ip).await?;
    let user = require_user(state, &session.user_id).await?;
    let methods = methods_of(state, &user).await?;
    let has_one = match kind {
        ReauthenticationWebAuthnKind::Passkey => methods.passkey,
        ReauthenticationWebAuthnKind::SecurityKey => {
            methods.second_step.is_some_and(|step| step.security_key)
        }
    };
    if !has_one {
        return Err(DomainError::BadData(
            kind.none_offered_message().to_string(),
        ));
    }
    let rp = relying_party(state)?;
    let keys = verified_keys(&user);
    generate_webauthn_options(
        state.challenges.as_ref(),
        &rp,
        &session.session_id,
        &user.id,
        kind,
        &keys,
    )
    .await
    .map_err(key_failure)
}

/// The person's attempts from this client (`IdentityRateLimit`'s
/// Reauthentication bucket), counted before anything is read.
async fn assert_within_rate_limit(
    state: &CoreDomainState,
    session: &Session,
    client_ip: &str,
) -> Result<(), DomainError> {
    let account = session.user_id.to_ascii_lowercase();
    let bucket = IdentityRateLimitBucket::Reauthentication;
    match state
        .identity_rate_limit
        .consume(bucket, &account, client_ip)
        .await
    {
        RateLimitDecision::Allowed => Ok(()),
        RateLimitDecision::RateLimited { .. } => Err(DomainError::TooManyRequests(
            TOO_MANY_ATTEMPTS_MESSAGE.to_string(),
        )),
        RateLimitDecision::CounterUnavailable => Err(DomainError::ServiceUnavailable(
            UNAVAILABLE_MESSAGE.to_string(),
        )),
    }
}

/// Which way a proof is checked, or a refusal that says what is missing
/// (Node's `assertProofShape`). Reads no secret.
fn proof_kind<'a>(methods: &Methods, proof: &'a Proof) -> Result<ProofKind<'a>, DomainError> {
    if let Some(answer) = &proof.passkey_credential {
        if !methods.passkey {
            return Err(DomainError::BadData(NO_PASSKEY_MESSAGE.to_string()));
        }
        return Ok(ProofKind::Passkey(answer));
    }
    if !methods.password {
        let message = if methods.passkey {
            NO_PASSWORD_MESSAGE
        } else {
            SIGN_IN_AGAIN_MESSAGE
        };
        return Err(DomainError::BadData(message.to_string()));
    }
    if proof.password.as_deref().is_none_or(str::is_empty) {
        return Err(DomainError::BadData(PASSWORD_REQUIRED_MESSAGE.to_string()));
    }
    if let Some(step) = methods.second_step {
        let has_text =
            |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
        let has_key = proof.security_key_credential.is_some();
        if !has_text(&proof.code) && !has_text(&proof.backup_code) && !has_key {
            return Err(DomainError::BadData(
                SECOND_STEP_REQUIRED_MESSAGE.to_string(),
            ));
        }
        if has_key && !step.security_key {
            return Err(DomainError::BadData(
                ReauthenticationWebAuthnKind::SecurityKey
                    .none_offered_message()
                    .to_string(),
            ));
        }
    }
    Ok(ProofKind::Password)
}

/// What was wrong with a proof, in words, or `None` when it confirms (Node's
/// `checkProof`): the passkey; or the password, then - only once the
/// password is right, so no backup code is spent on a wrong one - the second
/// step.
async fn check_proof(
    state: &Arc<CoreDomainState>,
    session: &Session,
    user: &UserRecord,
    methods: &Methods,
    kind: ProofKind<'_>,
    proof: &Proof,
    origin: &RequestOrigin,
) -> Result<Option<String>, DomainError> {
    if let ProofKind::Passkey(answer) = kind {
        let passkey = ReauthenticationWebAuthnKind::Passkey;
        return check_key(state, session, user, passkey, answer).await;
    }
    let password = proof.password.as_deref().unwrap_or_default();
    if !password_is_right(state, user, password).await {
        return Ok(Some(WRONG_PASSWORD_MESSAGE.to_string()));
    }
    if methods.second_step.is_none() {
        return Ok(None);
    }
    if let Some(answer) = &proof.security_key_credential {
        let security_key = ReauthenticationWebAuthnKind::SecurityKey;
        return check_key(state, session, user, security_key, answer).await;
    }
    if let Some(code) = proof.backup_code.as_deref().filter(|code| !code.is_empty()) {
        if !spend_backup_code(state, user, code).await? {
            return Ok(Some(WRONG_BACKUP_CODE_MESSAGE.to_string()));
        }
        // The code is gone for good, as a sign-in's is, and its owner hears of it.
        tell_owner_of_backup_code_used(state, user, origin);
        return Ok(None);
    }
    let code = proof.code.as_deref().unwrap_or_default();
    Ok(match use_code_of_any_app(state, user, code).await? {
        EnteredCode::Right => None,
        EnteredCode::Wrong => Some(WRONG_CODE_MESSAGE.to_string()),
        EnteredCode::Used => Some(USED_CODE_MESSAGE.to_string()),
    })
}

/// A key's answer (Node's `checkKey`): `None` when it confirms, with its new
/// sign count stored; why not, when it does not.
async fn check_key(
    state: &CoreDomainState,
    session: &Session,
    user: &UserRecord,
    kind: ReauthenticationWebAuthnKind,
    answer: &Value,
) -> Result<Option<String>, DomainError> {
    let rp = relying_party(state)?;
    let keys = verified_keys(user);
    let verified = verify_webauthn_assertion(
        state.challenges.as_ref(),
        &rp,
        &session.session_id,
        &user.id,
        kind,
        &keys,
        answer,
    )
    .await;
    match verified.map_err(key_failure) {
        Ok(key) => {
            let store = &state.store;
            store
                .set_webauthn_counter(&user.id, &key.id, key.counter)
                .await?;
            Ok(None)
        }
        Err(DomainError::BadData(message)) => Ok(Some(message)),
        Err(failure) => Err(failure),
    }
}

/// A key check's refusal as it is, and the challenge store's failure as
/// Node's `DatabaseNotConnectedException` (500).
fn key_failure(err: AuthError) -> DomainError {
    match err {
        AuthError::BadData(message) => DomainError::BadData(message),
        _ => DomainError::Internal(CHALLENGE_STORE_UNAVAILABLE_MESSAGE.to_string()),
    }
}

/// The WebAuthn relying party the server is: `HOST` without its port, and
/// the origin with it. A host that is no host is the server's fault.
pub(crate) fn relying_party(state: &CoreDomainState) -> Result<RelyingPartyConfig, DomainError> {
    RelyingPartyConfig::from_host(state.config.http_protocol, &state.config.host)
        .map_err(misconfigured)
}

fn misconfigured(err: AuthError) -> DomainError {
    DomainError::Internal(err.to_string())
}

/// The password, checked against the account's own salt as a sign-in checks
/// it (Node's `verifyHashedColumnValue`): its hash under `ENCRYPTION_SECRET`
/// or, while that is rotated, under the secret before. A password that is
/// right is taken off those still to hash again, and one whose hash was not
/// written as today's are - under the secret before, or by an older scheme -
/// is hashed again ([`hash_password_again`]).
async fn password_is_right(state: &CoreDomainState, user: &UserRecord, password: &str) -> bool {
    let stored = user.password_hash.as_deref().unwrap_or_default();
    let salt = user.password_salt.as_deref();
    let checked = PasswordHash::verify_with_rotation(
        password,
        stored,
        salt,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    );
    let outcome = match checked {
        Ok(outcome) if outcome.matched => outcome,
        _ => return false,
    };
    state.store.mark_password_presented(&user.id).await;
    if outcome.needs_upgrade {
        let rehashed = hash_password_again(state, user, password).await;
        if let Err(error) = rehashed {
            tracing::error!(%error, "A password could not be hashed again with ENCRYPTION_SECRET: it is hashed again when it is next right.");
        }
    }
    true
}

/// `user`'s `password`, hashed again with `ENCRYPTION_SECRET` and a new
/// salt, stored in place of the hash it was read with unless that has
/// changed since (Node's `verifyHashedColumnValue` upgrade).
async fn hash_password_again(
    state: &CoreDomainState,
    user: &UserRecord,
    password: &str,
) -> Result<(), DomainError> {
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(password, &salt, &state.config.encryption_secret)
        .map_err(misconfigured)?;
    let rehash = PasswordRehash {
        read_hash: user.password_hash.as_deref().unwrap_or_default(),
        read_salt: user.password_salt.as_deref(),
        hash: &hash,
        salt: &salt,
    };
    state.store.rehash_password(&user.id, rehash).await
}

/// What `code` is to the account's verified authenticator apps: used up by
/// this when one of them shows it now.
async fn use_code_of_any_app(
    state: &CoreDomainState,
    user: &UserRecord,
    code: &str,
) -> Result<EnteredCode, DomainError> {
    let used = state.challenges.as_ref();
    let now_seconds = state.clock.now_ms() / 1_000;
    let mut entered = EnteredCode::Wrong;
    for app in user
        .totp_authenticators
        .iter()
        .filter(|app| app.is_verified)
    {
        let of_this_app =
            use_authenticator_code(used, &app.id, &app.secret, code, now_seconds).await;
        match of_this_app.map_err(unavailable)? {
            EnteredCode::Right => return Ok(EnteredCode::Right),
            EnteredCode::Used => entered = EnteredCode::Used,
            EnteredCode::Wrong => {}
        }
    }
    Ok(entered)
}

/// Spends one of the account's unused backup codes, if `code` is one.
async fn spend_backup_code(
    state: &CoreDomainState,
    user: &UserRecord,
    code: &str,
) -> Result<bool, DomainError> {
    if normalize_backup_code(code).is_empty() {
        return Ok(false);
    }
    let hash = hash_backup_code(code, &user.id, &state.config.encryption_secret);
    state.store.consume_backup_code(&user.id, &hash).await
}

/// The session that used its allowance up ends, and the browser is signed
/// out (Node's `endSession`): the refusal to answer with, or why the session
/// could not be ended. `user`, whose session it is, is told so by the attempt
/// that ended it, not by one that finds it over.
async fn end_session(
    state: &Arc<CoreDomainState>,
    session: &Session,
    user: &UserRecord,
    origin: &RequestOrigin,
) -> Result<DomainError, DomainError> {
    let store = &state.store;
    let is_ended_now = store
        .revoke_live_session(&session.user_id, &session.session_id)
        .await?;
    forget_attempts(state, session).await;
    if is_ended_now {
        tell_owner_of_signed_out_session(state, user, origin);
    }
    tracing::info!(user_id = %session.user_id, "A session was signed out after {REAUTHENTICATION_FAILURES_BEFORE_SIGN_OUT} wrong attempts to confirm it was theirs.");
    Ok(DomainError::NotAuthenticated(
        SIGNED_OUT_MESSAGE.to_string(),
    ))
}

/// Never fails: the confirmation stands, and the count is forgotten with the session.
async fn forget_attempts(state: &CoreDomainState, session: &Session) {
    if let Err(err) = state.reauthentication.delete(&attempts_key(session)).await {
        tracing::warn!(error = %err, "Reauthentication: could not forget a session's attempts.");
    }
}

/// What cannot be read or kept in the cache is told in one sentence.
pub(crate) fn unavailable<E>(_: E) -> DomainError {
    DomainError::ServiceUnavailable(UNAVAILABLE_MESSAGE.to_string())
}

/// One key per session, whatever the case its ID is written in.
fn confirmed_key(session: &Session) -> String {
    format!(
        "{CONFIRMED_KEY_PREFIX}{}",
        session.session_id.to_ascii_lowercase()
    )
}

fn attempts_key(session: &Session) -> String {
    format!(
        "{ATTEMPTS_KEY_PREFIX}{}",
        session.session_id.to_ascii_lowercase()
    )
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;
    use crate::state::UserTotpAuthenticator;
    use crate::CoreDomainConfig;
    use ou_base_api::InMemoryAuthResolver;

    #[test]
    fn proof_and_totp_debug_redact_secrets() {
        let mut body = Map::new();
        body.insert("password".into(), Value::String("super-secret-pw".into()));
        body.insert("code".into(), Value::String("123456".into()));
        body.insert("backupCode".into(), Value::String("BACKUP-9999".into()));
        body.insert(
            "passkeyCredential".into(),
            Value::String("raw-passkey-assertion".into()),
        );
        let proof = Proof::from_body(&body);
        let printed = format!("{proof:?}");
        assert!(printed.contains("[REDACTED]"));
        for secret in [
            "super-secret-pw",
            "123456",
            "BACKUP-9999",
            "raw-passkey-assertion",
        ] {
            assert!(!printed.contains(secret), "leaked {secret}: {printed}");
        }

        let totp = UserTotpAuthenticator {
            id: "totp-1".into(),
            name: "Work".into(),
            secret: "JBSWY3DPEHPK3PXP".into(),
            is_verified: true,
        };
        let printed_totp = format!("{totp:?}");
        assert!(printed_totp.contains("[REDACTED]"));
        assert!(!printed_totp.contains("JBSWY3DPEHPK3PXP"));
    }

    #[test]
    fn session_sign_in_confirmation_window_and_reauth_routes_cover_all_methods(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let now_dt = chrono::DateTime::parse_from_rfc3339("2026-12-18T12:00:00Z")?
            .with_timezone(&chrono::Utc);
        let now_ms = now_dt.timestamp_millis();

        // Confirmed inside window -> Some(until); expired -> None; Refused -> None
        let confirmed_row = LiveSessionRow {
            created_at_ms: now_ms - 60_000,
            sign_in: Some(SessionSignIn {
                method: SignInMethod::Google,
                second_factor: None,
                sso_provider_id: None,
                sso_provider_name: None,
                sso_project_id: None,
                sign_in_again: Some(SessionSignInAgain::Confirmed {
                    reauthenticated_at: now_dt - chrono::Duration::minutes(1),
                }),
            }),
        };
        assert!(sign_in_confirmed_until_from_row(&confirmed_row, now_ms).is_some());

        let expired_row = LiveSessionRow {
            created_at_ms: now_ms - WINDOW_MS - 60_000,
            sign_in: Some(SessionSignIn {
                method: SignInMethod::Google,
                second_factor: None,
                sso_provider_id: None,
                sso_provider_name: None,
                sso_project_id: None,
                sign_in_again: Some(SessionSignInAgain::Confirmed {
                    reauthenticated_at: now_dt - chrono::Duration::hours(2),
                }),
            }),
        };
        assert!(sign_in_confirmed_until_from_row(&expired_row, now_ms).is_none());

        let refused_row = LiveSessionRow {
            created_at_ms: now_ms - 10_000,
            sign_in: Some(SessionSignIn {
                method: SignInMethod::Microsoft,
                second_factor: None,
                sso_provider_id: None,
                sso_provider_name: None,
                sso_project_id: None,
                sign_in_again: Some(SessionSignInAgain::Refused {
                    refusal: ou_auth::request_origin::SignInAgainRefusal::ReusedSession,
                }),
            }),
        };
        assert!(sign_in_confirmed_until_from_row(&refused_row, now_ms).is_none());

        // SignInLink uses session creation time; Password without sign_in_again is None
        let link_row = LiveSessionRow {
            created_at_ms: now_ms - 10_000,
            sign_in: Some(SessionSignIn {
                method: SignInMethod::SignInLink,
                second_factor: None,
                sso_provider_id: None,
                sso_provider_name: None,
                sso_project_id: None,
                sign_in_again: None,
            }),
        };
        assert!(sign_in_confirmed_until_from_row(&link_row, now_ms).is_some());

        let pw_row = LiveSessionRow {
            created_at_ms: now_ms - 10_000,
            sign_in: Some(SessionSignIn {
                method: SignInMethod::Password,
                second_factor: None,
                sso_provider_id: None,
                sso_provider_name: None,
                sso_project_id: None,
                sign_in_again: None,
            }),
        };
        assert!(sign_in_confirmed_until_from_row(&pw_row, now_ms).is_none());

        // Provider method predicate
        for m in [
            SignInMethod::Google,
            SignInMethod::Microsoft,
            SignInMethod::Saml,
            SignInMethod::OpenIdConnect,
            SignInMethod::Vercel,
        ] {
            assert!(is_provider_sign_in_method(m));
        }
        for m in [
            SignInMethod::Password,
            SignInMethod::SignInLink,
            SignInMethod::Passkey,
        ] {
            assert!(!is_provider_sign_in_method(m));
        }

        // Route building across every SignInMethod variant
        assert_eq!(sign_in_again_route(None), (None, "SignInPage", None));
        let make =
            |method, pid: Option<&str>, proj: Option<&str>, pname: Option<&str>| SessionSignIn {
                method,
                second_factor: None,
                sso_provider_id: pid.map(str::to_string),
                sso_provider_name: pname.map(str::to_string),
                sso_project_id: proj.map(str::to_string),
                sign_in_again: None,
            };
        assert_eq!(
            sign_in_again_route(Some(&make(SignInMethod::Google, None, None, None))),
            (
                Some("/google/sign-in".into()),
                "Google",
                Some("Google".into())
            )
        );
        assert_eq!(
            sign_in_again_route(Some(&make(SignInMethod::Microsoft, None, None, None))),
            (
                Some("/microsoft/sign-in".into()),
                "Microsoft",
                Some("Microsoft".into())
            )
        );
        assert_eq!(
            sign_in_again_route(Some(&make(SignInMethod::Vercel, None, None, None))),
            (None, "Vercel", Some("Vercel".into()))
        );
        assert_eq!(
            sign_in_again_route(Some(&make(SignInMethod::Saml, None, None, None))),
            (None, "SignInPage", None)
        );
        assert_eq!(
            sign_in_again_route(Some(&make(
                SignInMethod::Saml,
                Some("sso-1"),
                Some("proj-1"),
                Some("Okta")
            ))),
            (
                Some("/sso/proj-1/sso-1".into()),
                "SingleSignOn",
                Some("Okta".into())
            )
        );
        assert_eq!(
            sign_in_again_route(Some(&make(
                SignInMethod::Saml,
                Some("sso-1"),
                None,
                Some("Okta")
            ))),
            (
                Some("/global-sso/sso-1".into()),
                "SingleSignOn",
                Some("Okta".into())
            )
        );
        assert_eq!(
            sign_in_again_route(Some(&make(SignInMethod::OpenIdConnect, None, None, None))),
            (None, "SignInPage", None)
        );
        assert_eq!(
            sign_in_again_route(Some(&make(
                SignInMethod::OpenIdConnect,
                Some("oidc-1"),
                Some("proj-1"),
                Some("Auth0")
            ))),
            (
                Some("/oidc/proj-1/oidc-1".into()),
                "SingleSignOn",
                Some("Auth0".into())
            )
        );
        assert_eq!(
            sign_in_again_route(Some(&make(
                SignInMethod::OpenIdConnect,
                Some("oidc-1"),
                None,
                None
            ))),
            (Some("/global-oidc/oidc-1".into()), "SingleSignOn", None)
        );
        assert_eq!(
            sign_in_again_route(Some(&make(SignInMethod::Passkey, None, None, None))),
            (None, "SignInPage", None)
        );
        Ok(())
    }

    #[tokio::test]
    async fn read_live_session_row_pg_coverage_push() -> Result<(), Box<dyn std::error::Error>> {
        // read_live_session_row against real PG (in-memory None, bad UUID None, PG UserSession row found)
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let uid = uuid::Uuid::new_v4();
        let sid = uuid::Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'reauth@example.test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(format!("ra-{}", uid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserSession" (
                   "_id", "userId", "isRevoked", "refreshToken", "refreshTokenExpiresAt",
                   "additionalInfo", "createdAt", "updatedAt", "version"
               ) VALUES ($1, $2, FALSE, 'rt-1', NOW() + INTERVAL '1 day', $3, NOW(), NOW(), 1)"#,
        )
        .bind(sid)
        .bind(uid)
        .bind(json!({"signIn": {"method": "signInLink"}}))
        .execute(&pool)
        .await?;

        let pg_store: Arc<dyn crate::CoreStore> = Arc::new(crate::pg_store::PgCoreStore::new(pool));
        let pg_state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("reauth-sec")),
            pg_store,
        );
        assert!(read_live_session_row(
            &pg_state,
            &Session {
                user_id: "bad-uuid".into(),
                session_id: "bad-uuid".into(),
            }
        )
        .await?
        .is_none());
        let found_row = read_live_session_row(
            &pg_state,
            &Session {
                user_id: uid.to_string(),
                session_id: sid.to_string(),
            },
        )
        .await?;
        assert!(found_row.is_some());
        Ok(())
    }
}
